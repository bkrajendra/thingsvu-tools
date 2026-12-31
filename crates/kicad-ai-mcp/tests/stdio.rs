// SPDX-License-Identifier: GPL-3.0-or-later
//! Drives the real `kicad-ai-mcp` binary over stdio with raw JSON-RPC, as an MCP host would.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    next_id: u64,
    /// The server's own account of what its tools are for, from `initialize`.
    instructions: String,
}

impl Mcp {
    async fn start() -> Self {
        Self::start_with(&[]).await
    }

    async fn start_with(args: &[&str]) -> Self {
        Self::start_in(args, &[]).await
    }

    async fn start_in(args: &[&str], env: &[(&str, &std::path::Path)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_kicad-ai-mcp"))
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut mcp = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            instructions: String::new(),
        };
        let init = mcp
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": { "name": "thingsvu-stdio-test", "version": "0" }
                }),
            )
            .await;
        assert_eq!(init["result"]["serverInfo"]["name"], "kicad-ai-mcp", "{init}");
        mcp.instructions = init["result"]["instructions"].as_str().unwrap_or_default().to_owned();
        mcp.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        mcp
    }

    async fn send(&mut self, message: Value) {
        let mut line = serde_json::to_string(&message).unwrap();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    /// Sends a request and returns its response. Every stdout line must be a JSON-RPC message.
    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        loop {
            let line = tokio::time::timeout(Duration::from_secs(180), self.stdout.next_line())
                .await
                .expect("response timeout")
                .unwrap()
                .expect("server closed stdout");
            let message: Value =
                serde_json::from_str(&line).unwrap_or_else(|e| panic!("non-JSON on stdout ({e}): {line}"));
            assert_eq!(message["jsonrpc"], "2.0", "not JSON-RPC: {line}");
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    async fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let response = self
            .request("tools/call", json!({ "name": tool, "arguments": arguments }))
            .await;
        response["result"]["structuredContent"].clone()
    }
}

#[tokio::test]
async fn lists_tools_and_returns_envelopes() {
    let mut mcp = Mcp::start().await;

    let tools = mcp.request("tools/list", json!({})).await;
    let mut names: Vec<_> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "bom_export",
            "bom_get",
            "bom_review",
            "checkpoint_create",
            "checkpoint_diff",
            "checkpoint_list",
            "checkpoint_restore",
            "design_readiness",
            "fp_get",
            "fp_search",
            "job_cancel",
            "job_status",
            "job_wait",
            "journal_list",
            "lib_apply_plan",
            "lib_check",
            "lib_import_plan",
            "parts_lookup",
            "pcb_apply_plan",
            "pcb_autoroute_plan",
            "pcb_close",
            "pcb_connectivity",
            "pcb_diff_pair_plan",
            "pcb_diff_pairs",
            "pcb_estimate",
            "pcb_export",
            "pcb_fab_package",
            "pcb_footprint_attrs_plan",
            "pcb_footprint_edit_plan",
            "pcb_footprint_update_plan",
            "pcb_get_footprint",
            "pcb_impedance",
            "pcb_info",
            "pcb_intent",
            "pcb_intent_plan",
            "pcb_length_match_plan",
            "pcb_list_drawings",
            "pcb_list_footprints",
            "pcb_list_nets",
            "pcb_list_tracks",
            "pcb_mechanical_info",
            "pcb_move_plan",
            "pcb_open",
            "pcb_outline_plan",
            "pcb_place_plan",
            "pcb_reload",
            "pcb_render",
            "pcb_repair_plan",
            "pcb_review",
            "pcb_route_plan",
            "pcb_rules",
            "pcb_rules_plan",
            "pcb_run_drc",
            "pcb_save",
            "pcb_silk_plan",
            "pcb_silk_tidy_plan",
            "pcb_stackup_plan",
            "pcb_stitch_plan",
            "pcb_track_edit_plan",
            "pcb_update_from_schematic_plan",
            "pcb_zone_edit_plan",
            "pcb_zone_plan",
            "readiness_accept",
            "sch_annotate_plan",
            "sch_apply_plan",
            "sch_arrange_plan",
            "sch_create_demo_circuit",
            "sch_declutter_plan",
            "sch_describe_layout",
            "sch_draw_plan",
            "sch_edit_items_plan",
            "sch_export_netlist",
            "sch_footprint_plan",
            "sch_get_netlist",
            "sch_get_symbol_pins",
            "sch_hierarchy",
            "sch_label_plan",
            "sch_list_symbols",
            "sch_page_plan",
            "sch_pin_net_plan",
            "sch_plan_changes",
            "sch_reconnect_plan",
            "sch_render",
            "sch_repair_plan",
            "sch_review",
            "sch_run_erc",
            "sch_save",
            "sch_set_field",
            "sch_set_fields_plan",
            "sch_sheet_plan",
            "sch_shift_plan",
            "sch_tidy_plan",
            "sch_wire_plan",
            "session_close",
            "session_list_documents",
            "session_open",
            "session_reload",
            "session_status",
            "sym_get",
            "sym_search"
        ]
    );

    // The instructions say which tool to use for which job: every tool they name exists, and the
    // tools that were hard to find in the ESP32-S3 session (and every plan tool) are named.
    let named: std::collections::BTreeSet<&str> = mcp
        .instructions
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        // A DRC violation type, not a tool.
        .filter(|w| *w != "lib_footprint_mismatch")
        .filter(|w| {
            [
                "pcb_",
                "sch_",
                "sym_",
                "fp_",
                "bom_",
                "parts_",
                "lib_",
                "checkpoint_",
                "session_",
            ]
            .iter()
            .any(|p| w.starts_with(p))
        })
        .collect();
    for n in &named {
        assert!(
            names.iter().any(|t| t == n),
            "the instructions name '{n}', which is not a tool"
        );
    }
    for important in [
        "pcb_route_plan",
        "pcb_autoroute_plan",
        "pcb_track_edit_plan",
        "pcb_rules_plan",
        "pcb_intent_plan",
        "sch_set_fields_plan",
        "sch_pin_net_plan",
        "bom_review",
        "parts_lookup",
        "pcb_fab_package",
        "pcb_reload",
        "checkpoint_restore",
        "sym_search",
    ] {
        assert!(named.contains(important), "the instructions do not mention {important}");
    }
    for n in names.iter().filter(|n| n.ends_with("_plan")) {
        assert!(
            named.contains(n.as_str()),
            "the plan tool {n} is not in the instructions"
        );
    }
    let described = tools["result"]["tools"].as_array().unwrap();
    assert!(
        described
            .iter()
            .all(|t| t["description"].as_str().is_some_and(|d| d.len() > 40)),
        "every tool has a description that says what it is for"
    );

    let status = mcp.call("session_status", json!({})).await;
    assert_eq!(status["ok"], true, "{status}");
    assert_eq!(status["result_state"], "done");
    assert_eq!(status["result"]["sessions"], json!([]));
    // Whether an autorouter is set up is always reported, with where to look when it is not.
    assert!(status["result"]["autorouter"]["configured"].is_boolean(), "{status}");
    assert_eq!(status["result"]["autorouter"]["tool"], "pcb_autoroute_plan");
    assert!(status["correlation_id"].as_str().unwrap().starts_with("req-"));

    let relative = mcp
        .call("session_open", json!({ "schematic_path": "relative.kicad_sch" }))
        .await;
    assert_eq!(relative["ok"], false);
    assert_eq!(relative["result_state"], "rejected");
    assert_eq!(relative["error"]["code"], "INVALID_ARGUMENT");

    let missing = mcp.call("session_close", json!({ "session_id": "nope" })).await;
    assert_eq!(missing["error"]["code"], "NO_SESSION");

    // Unknown fields are rejected by the input schema, before the tool runs.
    let response = mcp
        .request(
            "tools/call",
            json!({ "name": "session_status", "arguments": { "bogus": 1 } }),
        )
        .await;
    assert!(
        response.get("error").is_some() || response["result"]["isError"] == true,
        "{response}"
    );

    drop(mcp.stdin);
    let _ = tokio::time::timeout(Duration::from_secs(10), mcp.child.wait()).await;
}

#[tokio::test]
async fn live_headless_session_round_trip() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("mcp-new.kicad_sch");

    let mut mcp = Mcp::start().await;
    let status = mcp.call("session_status", json!({})).await;
    let installs = status["result"]["kicad_installs"].as_array().unwrap();
    assert!(installs.iter().any(|i| i["series"] == 11), "{status}");

    let opened = mcp
        .call("session_open", json!({ "schematic_path": schematic, "create": true }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let result = &opened["result"];
    assert_eq!(result["connected"], true);
    // 10.99 is the nightly of 11.
    let version = result["kicad_version"].as_str().unwrap();
    assert!(version.starts_with("10.99") || version.starts_with("11."), "{version}");
    assert_eq!(result["capabilities"]["sch.place_symbol"]["available"], true);
    assert_eq!(result["capabilities"]["sch.erc"]["backend"], "kicad_cli");
    assert_eq!(opened["provenance"][0]["origin"], "kicad_ipc");
    let id = result["session_id"].as_str().unwrap().to_owned();

    let listed = mcp.call("session_status", json!({})).await;
    assert_eq!(listed["result"]["sessions"].as_array().unwrap().len(), 1);

    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    let after = mcp.call("session_status", json!({ "session_id": id })).await;
    assert_eq!(after["error"]["code"], "NO_SESSION");
}

#[tokio::test]
async fn live_read_tools_on_the_fixture() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/two-resistor-series-chain");
    for file in ["kicad-demo.kicad_sch", "kicad-demo.kicad_pro"] {
        std::fs::copy(fixture.join(file), dir.join(file)).unwrap();
    }

    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": dir.join("kicad-demo.kicad_sch") }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert_eq!(symbols["ok"], true, "{symbols}");
    assert_eq!(symbols["result"]["count"], 2);
    let r1 = &symbols["result"]["symbols"][0];
    assert_eq!(
        (
            r1["reference"].as_str(),
            r1["value"].as_str(),
            r1["library_id"].as_str()
        ),
        (Some("R1"), Some("10k"), Some("Device:R"))
    );
    assert_eq!(r1["position_mm"], json!({ "x": 50.8, "y": 50.8 }));
    assert_eq!(symbols["provenance"][0]["origin"], "kicad_ipc");

    let pins = mcp
        .call("sch_get_symbol_pins", json!({ "session_id": id, "symbol": r1["id"] }))
        .await;
    assert_eq!(
        pins["result"]["pins"][0]["position_mm"],
        json!({ "x": 50.8, "y": 46.99 }),
        "{pins}"
    );
    let ambiguous = mcp
        .call("sch_get_symbol_pins", json!({ "session_id": id, "symbol": "R7" }))
        .await;
    assert_eq!(ambiguous["error"]["code"], "SYMBOL_NOT_FOUND");

    let netlist = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert_eq!(netlist["result"]["count"], 3, "{netlist}");
    assert_eq!(netlist["result"]["unconnected_pins"], 0);
    let mid = netlist["result"]["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "/MID")
        .unwrap();
    let mid_pins: Vec<String> = mid["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| format!("{}.{}", p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()))
        .collect();
    assert_eq!(mid_pins, ["R1.2", "R2.1"]);

    let docs = mcp.call("session_list_documents", json!({ "session_id": id })).await;
    assert_eq!(docs["ok"], true, "{docs}");

    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
}

#[tokio::test]
async fn live_demo_circuit_end_to_end() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("demo.kicad_sch");

    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("session_open", json!({ "schematic_path": schematic, "create": true }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    // Plan only.
    let plan = mcp.call("sch_create_demo_circuit", json!({ "session_id": id })).await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["can_apply"], true);
    assert_eq!(plan["result"]["counts"]["symbols"], 2);
    assert!(
        mcp.call("sch_list_symbols", json!({ "session_id": id })).await["result"]["count"] == 0,
        "planning changes nothing"
    );

    // Apply without confirm is refused.
    let plan_id = plan["result"]["plan_id"].clone();
    let refused = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": false, "idempotency_key": "demo-key-0001" }),
        )
        .await;
    assert_eq!(refused["error"]["code"], "INVALID_ARGUMENT");

    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "demo-key-0001" }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result_state"], "done", "{applied}");
    assert_eq!(applied["result"]["verified"], true);
    assert_eq!(applied["result"]["undo_steps"], 2);

    // Same key again: replayed, not applied twice.
    let replay = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "demo-key-0001" }),
        )
        .await;
    assert!(replay["warnings"].to_string().contains("replayed"), "{replay}");
    assert_eq!(
        mcp.call("sch_list_symbols", json!({ "session_id": id })).await["result"]["count"],
        2
    );

    // The same plan with a new key is stale.
    let again = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "demo-key-0002" }),
        )
        .await;
    assert_eq!(again["error"]["code"], "STALE_PLAN", "{again}");

    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    assert_eq!(erc["ok"], true, "{erc}");
    assert_eq!(erc["provenance"][0]["origin"], "kicad_cli");
    println!(
        "ERC: {} errors, {} warnings: {}",
        erc["result"]["errors"], erc["result"]["warnings"], erc["result"]["violations"]
    );

    let render = mcp
        .request(
            "tools/call",
            json!({ "name": "sch_render", "arguments": { "session_id": id } }),
        )
        .await;
    let content = render["result"]["content"].as_array().unwrap();
    let image = content
        .iter()
        .find(|c| c["type"] == "image")
        .unwrap_or_else(|| panic!("no image block: {render}"));
    assert_eq!(image["mimeType"], "image/png");
    assert!(image["data"].as_str().unwrap().len() > 1000);

    let net_path = dir.join("demo.net");
    let exported = mcp
        .call(
            "sch_export_netlist",
            json!({ "session_id": id, "output_path": net_path }),
        )
        .await;
    assert_eq!(exported["result"]["nets"], 3, "{exported}");
    let outside = mcp
        .call(
            "sch_export_netlist",
            json!({ "session_id": id, "output_path": std::env::temp_dir().join("x.net") }),
        )
        .await;
    assert_eq!(outside["error"]["code"], "INVALID_ARGUMENT");

    let saved = mcp.call("sch_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");

    // The saved file, checked independently with kicad-cli.
    let installs = kicad_cli_runner::discover(&[]).await;
    // The newest: an older one cannot read what the session's KiCad saved.
    let cli = installs
        .iter()
        .filter(|i| i.version.series() >= 11)
        .max_by_key(|i| (i.version.major, i.version.minor, i.version.patch))
        .unwrap();
    let netlist =
        kicad_cli_runner::netlist::export_netlist(cli, &schematic, &dir.join("check.net"), Duration::from_secs(120))
            .await
            .unwrap();
    let topology = netlist.topology();
    for (name, pins) in [
        ("/INPUT", vec!["R1.1"]),
        ("/MID", vec!["R1.2", "R2.1"]),
        ("/OUTPUT", vec!["R2.2"]),
    ] {
        let pins: std::collections::BTreeSet<String> = pins.into_iter().map(str::to_owned).collect();
        assert!(topology.contains(&(name.to_owned(), pins)), "{name} in {topology:?}");
    }
    assert!(
        netlist
            .components
            .iter()
            .all(|c| c.value == "10k" && c.lib_source == "Device:R"),
        "{:?}",
        netlist.components
    );
}

#[tokio::test]
async fn live_file_provider_on_kicad_10() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("demo.kicad_sch");

    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "create": true, "provider": "file" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["result"]["provider"], "file");
    assert_eq!(opened["provenance"][0]["origin"], "project_file");
    assert!(
        opened["result"]["kicad_version"].as_str().unwrap().starts_with("10.0"),
        "{opened}"
    );
    assert_eq!(
        opened["result"]["capabilities"]["sch.place_symbol"]["backend"],
        "project_file"
    );
    assert_eq!(opened["result"]["capabilities"]["session.commits"]["available"], false);
    let id = opened["result"]["session_id"].clone();
    assert!(schematic.is_file(), "a file session creates the file");

    let plan = mcp.call("sch_create_demo_circuit", json!({ "session_id": id })).await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let plan_id = plan["result"]["plan_id"].clone();

    // An edit made outside the tool after planning makes the plan stale and changes nothing more.
    let original = std::fs::read_to_string(&schematic).unwrap();
    std::fs::write(&schematic, format!("{original}\n")).unwrap();
    let stale = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "file-key-0001" }),
        )
        .await;
    assert_eq!(stale["error"]["code"], "STALE_PLAN", "{stale}");
    std::fs::write(&schematic, &original).unwrap();

    // An editor that opened the file in the meantime blocks the change.
    let lock = dir.join("~demo.kicad_sch.lck");
    std::fs::write(&lock, "{}").unwrap();
    let plan = mcp.call("sch_create_demo_circuit", json!({ "session_id": id })).await;
    let plan_id = plan["result"]["plan_id"].clone();
    let blocked = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "file-key-0002" }),
        )
        .await;
    assert_eq!(blocked["error"]["code"], "DOCUMENT_OPEN_ELSEWHERE", "{blocked}");
    assert_eq!(std::fs::read_to_string(&schematic).unwrap(), original);
    std::fs::remove_file(&lock).unwrap();

    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "file-key-0003" }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result_state"], "done", "{applied}");
    assert_eq!(applied["result"]["verified"], true);
    assert_eq!(applied["result"]["undo_steps"], 0);
    let backup = applied["result"]["backup_path"]
        .as_str()
        .expect("the previous file is kept");
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);

    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert_eq!(symbols["result"]["count"], 2, "{symbols}");
    assert_eq!(symbols["provenance"][0]["origin"], "project_file");
    let pins = mcp
        .call("sch_get_symbol_pins", json!({ "session_id": id, "symbol": "R1" }))
        .await;
    assert_eq!(pins["result"]["pins"].as_array().unwrap().len(), 2, "{pins}");
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert_eq!(nets["provenance"][0]["origin"], "kicad_cli");
    assert_eq!(nets["result"]["unconnected_pins"], 0, "{nets}");

    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    assert_eq!(erc["ok"], true, "{erc}");
    assert!(
        erc["warnings"].to_string().contains("copy of the schematic file"),
        "{erc}"
    );

    let render = mcp
        .request(
            "tools/call",
            json!({ "name": "sch_render", "arguments": { "session_id": id } }),
        )
        .await;
    let image = render["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["type"] == "image")
        .unwrap_or_else(|| panic!("no image block: {render}"));
    assert_eq!(image["mimeType"], "image/png");

    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");

    // The file as KiCad 10 itself reads it.
    let installs = kicad_cli_runner::discover(&[]).await;
    let cli = installs
        .iter()
        .find(|i| i.version.series() == 10)
        .expect("a KiCad 10 install");
    let netlist =
        kicad_cli_runner::netlist::export_netlist(cli, &schematic, &dir.join("check.net"), Duration::from_secs(120))
            .await
            .unwrap();
    let topology = netlist.topology();
    for (name, pins) in [
        ("/INPUT", vec!["R1.1"]),
        ("/MID", vec!["R1.2", "R2.1"]),
        ("/OUTPUT", vec!["R2.2"]),
    ] {
        let pins: std::collections::BTreeSet<String> = pins.into_iter().map(str::to_owned).collect();
        assert!(topology.contains(&(name.to_owned(), pins)), "{name} in {topology:?}");
    }
    assert!(netlist
        .components
        .iter()
        .all(|c| c.value == "10k" && c.lib_source == "Device:R"));
}

#[tokio::test]
async fn live_review_tidy_and_set_field_through_mcp() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-tidy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("regulator.kicad_sch");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/v11/regulator-with-notes/regulator.kicad_sch"),
        &schematic,
    )
    .unwrap();

    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "file" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    // The review says what is wrong and what a tidy would do, and changes nothing.
    let before = std::fs::read(&schematic).unwrap();
    let review = mcp.call("sch_review", json!({ "session_id": id })).await;
    assert_eq!(review["ok"], true, "{review}");
    assert_eq!(review["result"]["parts"], 13, "{review}");
    assert_eq!(review["result"]["tidy"]["possible"], true, "{review}");
    assert!(
        review["result"]["problems"]
            .to_string()
            .contains("D2 and #PWR10 overlap"),
        "{review}"
    );
    assert_eq!(review["result"]["tidy"]["already_tidy"], false);
    assert_eq!(std::fs::read(&schematic).unwrap(), before, "a review changes nothing");

    let plan = mcp.call("sch_tidy_plan", json!({ "session_id": id })).await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    assert!(plan["result"]["moves"].as_array().unwrap().len() >= 10);
    assert!(plan["result"]["removals"].as_array().unwrap().len() >= 30);
    assert!(plan["result"]["readability_before"]["overlapping_symbols"]
        .as_array()
        .is_some());
    assert_eq!(std::fs::read(&schematic).unwrap(), before, "planning changes nothing");
    let plan_id = plan["result"]["plan_id"].clone();

    let refused = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": false, "idempotency_key": "tidy-key-0001" }),
        )
        .await;
    assert_eq!(refused["error"]["code"], "INVALID_ARGUMENT");

    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "tidy-key-0001" }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert!(applied["result"]["moved"].as_u64().unwrap() >= 10);
    assert!(applied["result"]["removed"].as_u64().unwrap() >= 30);

    // Reviewed again, it is tidy. The text KiCad put beside the parts may still run into things.
    let after = mcp.call("sch_review", json!({ "session_id": id })).await;
    assert_eq!(after["result"]["tidy"]["already_tidy"], true, "{after}");
    println!("PROBLEMS after tidy: {}", after["result"]["problems"]);

    // Declutter moves that text; afterwards nothing runs into anything.
    let declutter = mcp.call("sch_declutter_plan", json!({ "session_id": id })).await;
    assert_eq!(declutter["ok"], true, "{declutter}");
    println!("DECLUTTER {}", declutter["result"]["field_changes"]);
    if declutter["result"]["counts"]["field_changes"].as_u64().unwrap_or(0)
        + declutter["result"]["counts"]["labels"].as_u64().unwrap_or(0)
        > 0
    {
        let applied = mcp
            .call(
                "sch_apply_plan",
                json!({ "session_id": id, "plan_id": declutter["result"]["plan_id"], "confirm": true, "idempotency_key": "declutter-key-0001" }),
            )
            .await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
    }
    let after = mcp.call("sch_review", json!({ "session_id": id })).await;
    assert_eq!(after["result"]["problems"], json!([]), "{after}");
    assert_eq!(after["result"]["tidy"]["already_tidy"], true, "{after}");

    // Change one value. It needs confirm, a real part, and sensible text.
    let no_confirm = mcp
        .call(
            "sch_set_field",
            json!({ "session_id": id, "symbol": "R3", "field": "value", "text": "2k2", "confirm": false }),
        )
        .await;
    assert_eq!(no_confirm["error"]["code"], "INVALID_ARGUMENT");
    let unknown = mcp
        .call(
            "sch_set_field",
            json!({ "session_id": id, "symbol": "R99", "field": "value", "text": "2k2", "confirm": true }),
        )
        .await;
    assert_eq!(unknown["error"]["code"], "SYMBOL_NOT_FOUND", "{unknown}");
    let changed = mcp
        .call(
            "sch_set_field",
            json!({ "session_id": id, "symbol": "R3", "field": "value", "text": "2k2", "confirm": true }),
        )
        .await;
    assert_eq!(changed["ok"], true, "{changed}");
    assert_eq!(changed["result"]["value"], "2k2");
    let footprint = mcp
        .call(
            "sch_set_field",
            json!({ "session_id": id, "symbol": "R3", "field": "footprint", "text": "Resistor_SMD:R_0805_2012Metric", "confirm": true }),
        )
        .await;
    assert_eq!(
        footprint["result"]["footprint"], "Resistor_SMD:R_0805_2012Metric",
        "{footprint}"
    );
    assert_eq!(footprint["result"]["value"], "2k2", "the value is kept");
    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    let r3 = symbols["result"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["reference"] == "R3")
        .unwrap();
    assert_eq!(r3["value"], "2k2");

    // The result is still the same circuit, as KiCad reads it.
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert_eq!(nets["result"]["unconnected_pins"], 0, "{nets}");
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "ERC after tidy: {} errors, {} warnings",
        erc["result"]["errors"], erc["result"]["warnings"]
    );
}

/// Place parts by hand, let the wires break, then wire everything again: the circuit must come
/// out the same, and no part moves in the second step.
#[tokio::test]
async fn live_arrange_then_reconnect_through_mcp() {
    arrange_flow("file").await;
}

#[tokio::test]
async fn live_arrange_then_reconnect_through_the_api() {
    arrange_flow("headless").await;
}

async fn arrange_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-arrange-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("regulator.kicad_sch");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/v11/regulator-with-notes/regulator.kicad_sch"),
        &schematic,
    )
    .unwrap();

    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    assert_eq!(layout["ok"], true, "{layout}");
    let parts = layout["result"]["parts"].as_array().unwrap();
    assert!(parts.len() >= 10, "{layout}");
    assert!(parts[0]["pins"][0]["x"].is_number(), "{layout}");
    let nets_before = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    let count_before = nets_before["result"]["nets"].as_array().unwrap().len();

    // Move a few parts far away, turn one, and delete nothing yet.
    let key = |n: &str| format!("{n}-{}", std::process::id());
    let arrange = mcp
        .call(
            "sch_arrange_plan",
            json!({ "session_id": id, "edits": [
                { "reference": "C1", "x_mm": 200.0, "y_mm": 40.0 },
                { "reference": "C2", "dx_mm": 30.0, "dy_mm": 20.0, "rotate_deg": 90 },
                { "reference": "R3", "x_mm": 200.0, "y_mm": 90.0, "mirror": "y" },
            ] }),
        )
        .await;
    assert_eq!(arrange["ok"], true, "{arrange}");
    assert_eq!(arrange["result"]["counts"]["moves"], 3, "{arrange}");
    assert!(arrange["result"]["findings"]
        .to_string()
        .contains("ARRANGE_WIRES_LEFT_BEHIND"));
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": arrange["result"]["plan_id"], "confirm": true, "idempotency_key": key("arrange-1") }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["moved"], 3, "{applied}");

    // The circuit is broken now: KiCad no longer sees the nets it had.
    let broken = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    let moved_pins_net = |v: &serde_json::Value| {
        v["result"]["nets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["pins"].to_string().contains("\"C1\""))
            .count()
    };
    println!("nets with C1 before reconnect: {}", moved_pins_net(&broken));

    let reconnect = mcp.call("sch_reconnect_plan", json!({ "session_id": id })).await;
    assert_eq!(reconnect["ok"], true, "{reconnect}");
    assert_eq!(reconnect["result"]["can_apply"], true, "{reconnect}");
    assert_eq!(reconnect["result"]["counts"]["moves"], 0, "{reconnect}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": reconnect["result"]["plan_id"], "confirm": true, "idempotency_key": key("reconnect-1") }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    let nets_after = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert_eq!(nets_after["result"]["unconnected_pins"], 0, "{nets_after}");
    assert_eq!(nets_after["result"]["nets"].as_array().unwrap().len(), count_before);
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "ERC after arrange + reconnect: {} errors, {} warnings",
        erc["result"]["errors"], erc["result"]["warnings"]
    );

    // A tidy starts from a saved document (so that a failure can be reverted).
    let saved = mcp.call("sch_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");

    // Hints: keep C1 where it was put, and the rest is laid out around it.
    let tidy = mcp
        .call(
            "sch_tidy_plan",
            json!({ "session_id": id, "keep": ["C1"], "near": [{ "reference": "C2", "to": "C1", "side": "right", "gap_mm": 10.0 }] }),
        )
        .await;
    assert_eq!(tidy["ok"], true, "{tidy}");
    assert_eq!(tidy["result"]["can_apply"], true, "{tidy}");
    assert!(
        !tidy["result"]["moves"].to_string().contains("\"C1\""),
        "a kept part does not move: {tidy}"
    );
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": tidy["result"]["plan_id"], "confirm": true, "idempotency_key": key("hints-1") }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // Delete a part, then wire the rest again: the other parts keep their nets.
    let saved = mcp.call("sch_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let delete = mcp
        .call("sch_arrange_plan", json!({ "session_id": id, "delete": ["C2"] }))
        .await;
    assert_eq!(delete["result"]["counts"]["removals"], 1, "{delete}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": delete["result"]["plan_id"], "confirm": true, "idempotency_key": key("delete-1") }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    let reconnect = mcp.call("sch_reconnect_plan", json!({ "session_id": id })).await;
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": reconnect["result"]["plan_id"], "confirm": true, "idempotency_key": key("delete-2") }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert!(
        !symbols["result"]["symbols"].to_string().contains("\"C2\""),
        "C2 is gone"
    );

    // A bad request is refused, and an unknown part named.
    let bad = mcp
        .call(
            "sch_arrange_plan",
            json!({ "session_id": id, "edits": [{ "reference": "R99", "dx_mm": 1.0 }] }),
        )
        .await;
    assert_eq!(bad["result"]["can_apply"], false, "{bad}");
}

/// Drawings, labels, and notes: add, rename, turn, move, delete. Every plan leaves the nets as
/// they should be, which applying checks against KiCad.
#[tokio::test]
async fn live_labels_drawings_and_items_through_mcp() {
    text_tools_flow("file").await;
}

#[tokio::test]
async fn live_labels_drawings_and_items_through_the_api() {
    text_tools_flow("headless").await;
}

async fn text_tools_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-text-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("regulator.kicad_sch");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/v11/regulator-with-notes/regulator.kicad_sch"),
        &schematic,
    )
    .unwrap();
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let n = std::process::id();
    let mut step = 0;
    let mut apply = |plan: serde_json::Value| {
        step += 1;
        json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                "idempotency_key": format!("text-{provider}-{n}-{step}") })
    };

    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    assert_eq!(layout["ok"], true, "{layout}");
    let drawings_before = layout["result"]["drawings"].as_array().unwrap().len();
    let notes_before = layout["result"]["notes"].as_array().unwrap().len();
    assert!(layout["result"]["labels"][0]["id"].is_string(), "{layout}");
    let label = layout["result"]["labels"][0].clone();

    // Draw: a box around two parts with a title, a note, and a line.
    let draw = mcp
        .call(
            "sch_draw_plan",
            json!({ "session_id": id, "items": [
                { "kind": "box_around", "parts": ["U1", "C1"], "title": "Regulator", "margin_mm": 5.0 },
                { "kind": "text", "x_mm": 30.0, "y_mm": 150.0, "text": "Checked by assistant" },
                { "kind": "line", "x1_mm": 30.0, "y1_mm": 152.0, "x2_mm": 60.0, "y2_mm": 152.0 },
                { "kind": "circle", "x_mm": 80.0, "y_mm": 150.0, "radius_mm": 3.0 },
            ] }),
        )
        .await;
    assert_eq!(draw["ok"], true, "{draw}");
    assert_eq!(draw["result"]["can_apply"], true, "{draw}");
    let applied = mcp.call("sch_apply_plan", apply(draw)).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    assert_eq!(
        layout["result"]["drawings"].as_array().unwrap().len(),
        drawings_before + 3,
        "{layout}"
    );
    assert_eq!(
        layout["result"]["notes"].as_array().unwrap().len(),
        notes_before + 2,
        "{layout}"
    );
    mcp.call("sch_save", json!({ "session_id": id })).await;

    // Labels: a second name for a named net is refused; renaming works and keeps every net.
    let second = mcp
        .call(
            "sch_label_plan",
            json!({ "session_id": id, "add": [{ "text": "SECOND", "x_mm": label["at"]["x"], "y_mm": label["at"]["y"] }] }),
        )
        .await;
    assert_eq!(second["result"]["can_apply"], false, "{second}");
    assert!(
        second["result"]["findings"]
            .to_string()
            .contains("LABEL_NET_ALREADY_NAMED"),
        "{second}"
    );
    let rename = mcp
        .call(
            "sch_label_plan",
            json!({ "session_id": id, "rename": [{ "id": label["id"], "text": "RENAMED" }] }),
        )
        .await;
    assert_eq!(rename["result"]["can_apply"], true, "{rename}");
    let applied = mcp.call("sch_apply_plan", apply(rename)).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert!(nets["result"].to_string().contains("RENAMED"), "{nets}");
    mcp.call("sch_save", json!({ "session_id": id })).await;

    // Turn a label.
    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    let renamed = layout["result"]["labels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["text"] == "RENAMED")
        .unwrap()
        .clone();
    let turn = mcp
        .call(
            "sch_label_plan",
            json!({ "session_id": id, "turn": [{ "id": renamed["id"], "direction": "up" }] }),
        )
        .await;
    let applied = mcp.call("sch_apply_plan", apply(turn)).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;

    // Items: move the new note, delete the line and the circle, refuse to move a wire.
    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    let note = layout["result"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["text"] == "Checked by assistant")
        .unwrap()
        .clone();
    let wire = layout["result"]["wires"][0]["id"].clone();
    let shapes: Vec<serde_json::Value> = layout["result"]["drawings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["shape"].to_string().contains("circle") || d["shape"].to_string().contains("line"))
        .map(|d| d["id"].clone())
        .collect();
    let refused = mcp
        .call(
            "sch_edit_items_plan",
            json!({ "session_id": id, "moves": [{ "id": wire, "dx_mm": 1.0, "dy_mm": 0.0 }] }),
        )
        .await;
    assert_eq!(refused["result"]["can_apply"], false, "{refused}");
    let edit = mcp
        .call(
            "sch_edit_items_plan",
            json!({ "session_id": id, "remove": shapes, "moves": [{ "id": note["id"], "dx_mm": 10.0, "dy_mm": 5.0 }] }),
        )
        .await;
    assert_eq!(edit["result"]["can_apply"], true, "{edit}");
    let applied = mcp.call("sch_apply_plan", apply(edit)).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    assert_eq!(
        layout["result"]["drawings"].as_array().unwrap().len(),
        drawings_before + 1,
        "{layout}"
    );
    let moved = layout["result"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["text"] == "Checked by assistant")
        .unwrap();
    assert_eq!(
        moved["at"]["x"].as_f64().unwrap(),
        note["at"]["x"].as_f64().unwrap() + 10.16,
        "snapped to the grid: {moved}"
    );
    // Text: after a tidy, move whatever text runs into something. The placements read back.
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let tidy = mcp.call("sch_tidy_plan", json!({ "session_id": id })).await;
    assert_eq!(tidy["result"]["can_apply"], true, "{tidy}");
    let applied = mcp.call("sch_apply_plan", apply(tidy)).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let declutter = mcp.call("sch_declutter_plan", json!({ "session_id": id })).await;
    assert_eq!(declutter["result"]["can_apply"], true, "{declutter}");
    let changes = declutter["result"]["counts"]["field_changes"].as_u64().unwrap_or(0)
        + declutter["result"]["counts"]["labels"].as_u64().unwrap_or(0);
    println!("DECLUTTER ({provider}): {changes} changes");
    if changes > 0 {
        let applied = mcp.call("sch_apply_plan", apply(declutter)).await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        assert!(applied["result"]["placements_checked"].as_u64().unwrap_or(0) > 0 || changes > 0);
    }
    let review = mcp.call("sch_review", json!({ "session_id": id })).await;
    let problems = review["result"]["problems"].to_string();
    assert!(!problems.contains("runs into"), "text still overlaps: {problems}");
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!("ERC after text tools ({provider}): {} errors", erc["result"]["errors"]);
}

#[tokio::test]
async fn read_only_mode_refuses_changes() {
    let mut mcp = Mcp::start_with(&["--read-only"]).await;
    for (tool, args) in [
        (
            "sch_apply_plan",
            json!({ "session_id": "s", "plan_id": "p", "confirm": true, "idempotency_key": "key-12345" }),
        ),
        ("sch_save", json!({ "session_id": "s" })),
        (
            "sch_export_netlist",
            json!({ "session_id": "s", "output_path": "C:/x/y.net" }),
        ),
    ] {
        let r = mcp.call(tool, args).await;
        assert_eq!(r["error"]["code"], "READ_ONLY_MODE", "{tool}: {r}");
    }
}

/// Against a real KiCad 11 editor: open a disposable, empty project in the nightly Schematic
/// Editor, press "KiCad AI: connect", then run with THINGSVU_GUI=1.
#[tokio::test]
async fn gui_editor_demo() {
    if std::env::var("THINGSVU_GUI").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI=1 with a registered KiCad editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let status = mcp.call("session_status", json!({})).await;
    println!("GUI EDITORS {}", status["result"]["gui_editors"]);
    assert!(
        !status["result"]["gui_editors"].as_array().unwrap().is_empty(),
        "press the KiCad AI button first"
    );

    let opened = mcp.call("session_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    println!(
        "GUI SESSION {} document {}",
        opened["result"]["kicad_version"], opened["result"]["document"]
    );
    println!("GUI CAPABILITIES {}", opened["result"]["capabilities"]);
    assert_eq!(opened["provenance"][0]["provider"], "gui");

    let before = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert_eq!(before["result"]["count"], 0, "use an empty project: {before}");

    let applied = mcp
        .call("sch_create_demo_circuit", json!({ "session_id": id, "apply": true, "confirm": true, "idempotency_key": format!("gui-{}", std::process::id()) }))
        .await;
    println!("GUI APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["undo_steps"], 2);

    // Values must persist in the editor (the full-object update did not in Phase 0).
    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    let values: Vec<_> = symbols["result"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["reference"].as_str().unwrap().to_owned(),
                s["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        values,
        [("R1".to_owned(), "10k".to_owned()), ("R2".to_owned(), "10k".to_owned())]
    );

    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "GUI ERC ok={} errors={} warnings={}",
        erc["ok"], erc["result"]["errors"], erc["result"]["warnings"]
    );
    let render = mcp
        .request(
            "tools/call",
            json!({ "name": "sch_render", "arguments": { "session_id": id } }),
        )
        .await;
    let has_image = render["result"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["type"] == "image");
    println!("GUI RENDER image={has_image}");

    // Saving in the GUI: recorded, not asserted (SaveDocument support in the editor is unverified).
    let saved = mcp.call("sch_save", json!({ "session_id": id })).await;
    println!("GUI SAVE {saved}");

    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: check the editor (two Ctrl+Z steps should remove the demo)");
}

/// Against a real KiCad 11 editor with a schematic open: review it, plan a tidy, apply it, and
/// check ERC. Open a **copy** of a design in the nightly Schematic Editor, press "KiCad AI:
/// connect", then run with THINGSVU_GUI_TIDY=1. Undo in the editor (Ctrl+Z twice) restores it.
#[tokio::test]
async fn gui_tidy_demo() {
    if std::env::var("THINGSVU_GUI_TIDY").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_TIDY=1 with a registered KiCad editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("session_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    println!("GUI SESSION {}", opened["result"]["document"]);

    let review = mcp.call("sch_review", json!({ "session_id": id })).await;
    println!("GUI REVIEW {}", review["result"]);
    assert_eq!(review["ok"], true, "{review}");
    let erc_before = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "GUI ERC BEFORE errors={} warnings={}",
        erc_before["result"]["errors"], erc_before["result"]["warnings"]
    );

    let plan = mcp.call("sch_tidy_plan", json!({ "session_id": id })).await;
    println!(
        "GUI PLAN counts={} findings={}",
        plan["result"]["counts"], plan["result"]["findings"]
    );
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({
                "session_id": id,
                "plan_id": plan["result"]["plan_id"],
                "confirm": true,
                "idempotency_key": format!("gui-tidy-{}", std::process::id())
            }),
        )
        .await;
    println!("GUI APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["undo_steps"], 2);

    let after = mcp.call("sch_review", json!({ "session_id": id })).await;
    println!("GUI REVIEW AFTER {}", after["result"]);
    let again = mcp.call("sch_tidy_plan", json!({ "session_id": id })).await;
    println!("GUI PLAN AGAIN removals={}", again["result"]["removals"]);
    assert_eq!(after["result"]["tidy"]["already_tidy"], true, "{after}");
    let erc_after = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "GUI ERC AFTER errors={} warnings={}",
        erc_after["result"]["errors"], erc_after["result"]["warnings"]
    );
    assert!(erc_after["result"]["errors"].as_u64() <= erc_before["result"]["errors"].as_u64());

    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: look at the editor; Ctrl+Z twice undoes the tidy");
}

/// Against a real KiCad 11 editor: move two parts, let their wires break, wire everything again.
/// Open a **copy** of a design, press "KiCad AI: connect", then run with THINGSVU_GUI_ARRANGE=1.
/// Ctrl+Z in the editor undoes each step.
#[tokio::test]
async fn gui_arrange_demo() {
    if std::env::var("THINGSVU_GUI_ARRANGE").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_ARRANGE=1 with a registered KiCad editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("session_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    let parts = layout["result"]["parts"].as_array().unwrap();
    let movable: Vec<&str> = parts
        .iter()
        .filter_map(|p| p["reference"].as_str())
        .filter(|r| !r.starts_with('#'))
        .take(2)
        .collect();
    println!("GUI ARRANGE moving {movable:?}");
    let erc_before = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    let edits: Vec<_> = movable
        .iter()
        .map(|r| json!({ "reference": r, "dx_mm": 25.4, "dy_mm": 12.7 }))
        .collect();
    let plan = mcp
        .call("sch_arrange_plan", json!({ "session_id": id, "edits": edits }))
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("gui-arrange-{}", std::process::id()) }),
        )
        .await;
    println!("GUI ARRANGE APPLY {applied}");
    assert_eq!(applied["ok"], true, "{applied}");

    let reconnect = mcp.call("sch_reconnect_plan", json!({ "session_id": id })).await;
    println!(
        "GUI RECONNECT PLAN counts={} findings={}",
        reconnect["result"]["counts"], reconnect["result"]["findings"]
    );
    assert_eq!(reconnect["result"]["can_apply"], true, "{reconnect}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": reconnect["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("gui-reconnect-{}", std::process::id()) }),
        )
        .await;
    println!("GUI RECONNECT APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let erc_after = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "GUI ERC before={} after={}",
        erc_before["result"]["errors"], erc_after["result"]["errors"]
    );
    assert!(erc_after["result"]["errors"].as_u64() <= erc_before["result"]["errors"].as_u64());
    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: look at the editor; Ctrl+Z undoes the steps");
}

/// Against a real KiCad 11 editor: report text that runs into things, move it, draw a titled box
/// around the first two parts, and report again. Open a **copy**, press "KiCad AI: connect", then
/// run with THINGSVU_GUI_TEXT=1. Ctrl+Z in the editor undoes each step.
#[tokio::test]
async fn gui_text_demo() {
    if std::env::var("THINGSVU_GUI_TEXT").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_TEXT=1 with a registered KiCad editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("session_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let review = mcp.call("sch_review", json!({ "session_id": id })).await;
    println!("GUI TEXT PROBLEMS BEFORE {}", review["result"]["problems"]);

    let declutter = mcp.call("sch_declutter_plan", json!({ "session_id": id })).await;
    println!(
        "GUI DECLUTTER counts={} changes={} findings={}",
        declutter["result"]["counts"], declutter["result"]["field_changes"], declutter["result"]["findings"]
    );
    assert_eq!(declutter["result"]["can_apply"], true, "{declutter}");
    let changes = declutter["result"]["counts"]["field_changes"].as_u64().unwrap_or(0)
        + declutter["result"]["counts"]["labels"].as_u64().unwrap_or(0);
    if changes > 0 {
        let applied = mcp
            .call(
                "sch_apply_plan",
                json!({ "session_id": id, "plan_id": declutter["result"]["plan_id"], "confirm": true,
                        "idempotency_key": format!("gui-declutter-{}", std::process::id()) }),
            )
            .await;
        println!("GUI DECLUTTER APPLY {applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
    }

    let layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
    let parts: Vec<&str> = layout["result"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["reference"].as_str())
        .filter(|r| !r.starts_with('#'))
        .take(2)
        .collect();
    let draw = mcp
        .call(
            "sch_draw_plan",
            json!({ "session_id": id, "items": [{ "kind": "box_around", "parts": parts, "title": "Assistant box" }] }),
        )
        .await;
    assert_eq!(draw["result"]["can_apply"], true, "{draw}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": draw["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("gui-draw-{}", std::process::id()) }),
        )
        .await;
    println!("GUI DRAW APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    let review = mcp.call("sch_review", json!({ "session_id": id })).await;
    println!("GUI TEXT PROBLEMS AFTER {}", review["result"]["problems"]);
    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: look at the editor; Ctrl+Z undoes the steps");
}

/// Parts and BOM: review, set fields, check and assign footprints, export. Every plan leaves the
/// nets as they were, and each field is read back.
#[tokio::test]
async fn live_bom_and_footprints_through_mcp() {
    bom_flow("file").await;
}

#[tokio::test]
async fn live_bom_and_footprints_through_the_api() {
    bom_flow("headless").await;
}

async fn bom_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-bom-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("regulator.kicad_sch");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/v11/regulator-with-notes/regulator.kicad_sch"),
        &schematic,
    )
    .unwrap();
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let n = std::process::id();
    let mut step = 0;
    let mut apply = |plan: serde_json::Value| {
        step += 1;
        json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                "idempotency_key": format!("bom-{provider}-{n}-{step}") })
    };

    // The BOM and its review, before any part data exists.
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await;
    assert_eq!(bom["ok"], true, "{bom}");
    let lines_before = bom["result"]["rows"].as_array().unwrap().len();
    assert!(lines_before >= 5, "{bom}");
    assert_eq!(bom["result"]["custom_fields"], json!([]), "{bom}");
    let review = mcp.call("bom_review", json!({ "session_id": id })).await;
    let codes = review["result"]["issues"].to_string();
    assert!(
        codes.contains("MISSING_MPN") && codes.contains("MISSING_SUPPLIER_PART"),
        "{review}"
    );
    assert!(!review["result"]["lookups"].as_array().unwrap().is_empty(), "{review}");

    // The same lines as calls to make on the parts service; the server looks nothing up.
    let parts = mcp.call("parts_lookup", json!({ "session_id": id })).await;
    assert_eq!(parts["ok"], true, "{parts}");
    assert_eq!(parts["result"]["source"]["name"], "pcbparts", "{parts}");
    assert_eq!(parts["result"]["source"]["kind"], "external", "{parts}");
    let requests = parts["result"]["requests"].as_array().unwrap();
    assert_eq!(
        requests.len(),
        review["result"]["lookups"].as_array().unwrap().len(),
        "{parts}"
    );
    assert!(
        requests
            .iter()
            .all(|r| r["status"] == "delegated" && !r["steps"].as_array().unwrap().is_empty()),
        "{parts}"
    );
    assert!(
        requests
            .iter()
            .any(|r| r["steps"][0]["tool"] == "jlc_search" && r["steps"][0]["arguments"]["query"].is_string()),
        "{parts}"
    );
    let only = mcp
        .call("parts_lookup", json!({ "session_id": id, "references": ["C1"] }))
        .await;
    assert!(
        only["result"]["requests"].as_array().unwrap().len() < requests.len(),
        "{only}"
    );
    let status = mcp.call("session_status", json!({})).await;
    assert_eq!(
        status["result"]["parts_lookup"]["source"]["name"], "pcbparts",
        "{status}"
    );

    // Fields: part numbers on the capacitors, and one resistor out of the BOM run.
    let plan = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": id, "edits": [
                { "reference": "C1", "fields": { "MPN": "GRM21BR61A106KE19", "Manufacturer": "Murata", "LCSC": "C440198" } },
                { "reference": "C2", "fields": { "MPN": "CL10B104KB8NNNC", "Manufacturer": "Samsung", "LCSC": "C1591" } },
                { "reference": "R3", "fields": { "DNP": "yes" } },
            ] }),
        )
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    assert_eq!(plan["result"]["counts"]["property_changes"], 7, "{plan}");
    let applied = mcp.call("sch_apply_plan", apply(plan)).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert!(
        applied["result"]["placements_checked"].as_u64().unwrap() >= 7,
        "{applied}"
    );
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await;
    let fields = bom["result"]["custom_fields"].to_string();
    assert!(
        fields.contains("MPN") && fields.contains("LCSC") && fields.contains("Manufacturer"),
        "{bom}"
    );
    assert!(
        bom["result"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["dnp"] == true && r["references"] == json!(["R3"])),
        "{bom}"
    );
    let reviewed = mcp.call("bom_review", json!({ "session_id": id })).await;
    assert!(
        !reviewed["result"]["lookups"].to_string().contains("\"C1\""),
        "C1 is complete now: {reviewed}"
    );
    let after = mcp
        .call("parts_lookup", json!({ "session_id": id, "references": ["C1"] }))
        .await;
    assert_eq!(
        after["result"]["requests"],
        json!([]),
        "nothing is left to look up for C1: {after}"
    );

    // A flag or field that makes no change, and bad requests, are refused or skipped.
    let same = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": id, "edits": [{ "reference": "C1", "fields": { "MPN": "GRM21BR61A106KE19" } }] }),
        )
        .await;
    assert!(
        same["result"]["findings"].to_string().contains("NOTHING_TO_CHANGE"),
        "{same}"
    );
    let bad = mcp
        .call("sch_set_fields_plan", json!({ "session_id": id, "edits": [{ "reference": "C1", "fields": { "Reference": "C9", "DNP": "maybe" } }] }))
        .await;
    assert_eq!(bad["result"]["can_apply"], false, "{bad}");

    // Footprints: search, read, check, assign.
    let search = mcp
        .call(
            "fp_search",
            json!({ "query": "r 0805", "library": "Resistor_SMD", "session_id": id }),
        )
        .await;
    assert_eq!(search["ok"], true, "{search}");
    assert!(
        search["result"]["footprints"]
            .to_string()
            .contains("Resistor_SMD:R_0805_2012Metric"),
        "{search}"
    );
    let footprint = mcp
        .call("fp_get", json!({ "id": "Resistor_SMD:R_0805_2012Metric" }))
        .await;
    assert_eq!(footprint["result"]["pad_count"], 2, "{footprint}");
    assert!(
        footprint["result"]["courtyard"]["width"].as_f64().unwrap() > 2.0,
        "{footprint}"
    );
    let missing = mcp.call("fp_get", json!({ "id": "Nope:Nothing" })).await;
    assert_eq!(missing["ok"], false, "{missing}");

    let check = mcp.call("sch_footprint_plan", json!({ "session_id": id })).await;
    assert_eq!(check["ok"], true, "{check}");
    println!("FOOTPRINT CHECK ({provider}): {}", check["result"]["findings"]);
    let unknown = mcp
        .call(
            "sch_footprint_plan",
            json!({ "session_id": id, "assign": [{ "reference": "R3", "footprint": "Nope:Nothing" }] }),
        )
        .await;
    assert_eq!(unknown["result"]["can_apply"], false, "{unknown}");
    let assign = mcp
        .call(
            "sch_footprint_plan",
            json!({ "session_id": id, "assign": [{ "reference": "R3", "footprint": "Resistor_SMD:R_0805_2012Metric" }] }),
        )
        .await;
    assert_eq!(assign["result"]["can_apply"], true, "{assign}");
    assert_eq!(assign["result"]["counts"]["property_changes"], 1, "{assign}");
    let applied = mcp.call("sch_apply_plan", apply(assign)).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    let r3 = symbols["result"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["reference"] == "R3")
        .unwrap();
    assert_eq!(r3["footprint"], "Resistor_SMD:R_0805_2012Metric", "{r3}");
    mcp.call("sch_save", json!({ "session_id": id })).await;

    // Export: the generic CSV has the custom fields; the JLCPCB one leaves the DNP part out.
    let generic = dir.join("bom.csv");
    let exported = mcp
        .call(
            "bom_export",
            json!({ "session_id": id, "output_path": generic, "preset": "generic" }),
        )
        .await;
    assert_eq!(exported["ok"], true, "{exported}");
    let text = std::fs::read_to_string(&generic).unwrap();
    assert!(text.contains("MPN") && text.contains("GRM21BR61A106KE19"), "{text}");
    let jlc = dir.join("jlc.csv");
    let exported = mcp
        .call(
            "bom_export",
            json!({ "session_id": id, "output_path": jlc, "preset": "jlcpcb" }),
        )
        .await;
    assert_eq!(exported["ok"], true, "{exported}");
    let text = std::fs::read_to_string(&jlc).unwrap();
    assert!(
        text.contains("Designator") && text.contains("LCSC Part #") && text.contains("C440198"),
        "{text}"
    );
    assert!(!text.contains("R3"), "the DNP part is left out: {text}");
    let outside = mcp
        .call(
            "bom_export",
            json!({ "session_id": id, "output_path": std::env::temp_dir().join("elsewhere.csv") }),
        )
        .await;
    assert_eq!(outside["error"]["code"], "INVALID_ARGUMENT", "{outside}");

    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!("ERC after BOM tools ({provider}): {} errors", erc["result"]["errors"]);
}

/// Against a real KiCad 11 editor: review the BOM, set a part-number field on the first part and
/// read it back, then check the footprints. Open a **copy**, press "KiCad AI: connect", then run
/// with THINGSVU_GUI_BOM=1. Ctrl+Z in the editor undoes the field change.
#[tokio::test]
async fn gui_bom_demo() {
    if std::env::var("THINGSVU_GUI_BOM").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_BOM=1 with a registered KiCad editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("session_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let review = mcp.call("bom_review", json!({ "session_id": id })).await;
    println!("GUI BOM REVIEW {}", review["result"]["issues"]);
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await;
    let first = bom["result"]["rows"][0]["references"][0].as_str().unwrap().to_owned();
    println!("GUI BOM first part {first}");
    let plan = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": id, "edits": [{ "reference": first, "fields": { "MPN": "TEST-PART-123" } }] }),
        )
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("gui-bom-{}", std::process::id()) }),
        )
        .await;
    println!("GUI BOM APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let check = mcp.call("sch_footprint_plan", json!({ "session_id": id })).await;
    println!("GUI FOOTPRINT CHECK {}", check["result"]["findings"]);
    let closed = mcp.call("session_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: look at part {first} (field MPN is hidden); Ctrl+Z undoes it");
}

fn board_fixture(name: &str, empty_board: bool) -> std::path::PathBuf {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/regulator-board");
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-board-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(source.join("regulator.kicad_sch"), dir.join("regulator.kicad_sch")).unwrap();
    if empty_board {
        std::fs::write(
            dir.join("regulator.kicad_pcb"),
            "(kicad_pcb (version 20261018) (generator \"pcbnew\") (generator_version \"10.99\")\n)\n",
        )
        .unwrap();
    } else {
        std::fs::copy(source.join("regulator.kicad_pcb"), dir.join("regulator.kicad_pcb")).unwrap();
    }
    dir.join("regulator.kicad_pcb")
}

/// Read a board, run DRC, render it, and review it.
#[tokio::test]
async fn live_board_read_drc_render_and_review_through_mcp() {
    board_read_flow("file").await;
}

#[tokio::test]
async fn live_board_read_drc_render_and_review_through_the_api() {
    board_read_flow("headless").await;
}

async fn board_read_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture(&format!("read-{provider}"), false);
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": provider }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(info["ok"], true, "{info}");
    assert_eq!(info["result"]["counts"]["footprints"], 11, "{info}");
    assert!(info["result"]["counts"]["pads"].as_u64().unwrap() >= 20, "{info}");
    assert!(info["result"]["counts"]["nets"].as_u64().unwrap() >= 6, "{info}");
    assert!(info["result"]["outline"].is_null(), "{info}");
    assert_eq!(info["result"]["copper_layers"], json!(["F.Cu", "B.Cu"]), "{info}");

    let list = mcp.call("pcb_list_footprints", json!({ "session_id": id })).await;
    assert_eq!(list["result"]["count"], 11, "{list}");
    let j1 = list["result"]["footprints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["reference"] == "J1")
        .unwrap();
    assert_eq!(j1["side"], "front");
    assert!((j1["at"]["x"].as_f64().unwrap() - 15.66).abs() < 0.02, "{j1}");
    assert!(
        j1["courtyard"]["width"].as_f64().unwrap() > 2.0,
        "courtyards come from the libraries: {j1}"
    );

    let u1 = mcp
        .call("pcb_get_footprint", json!({ "session_id": id, "reference": "U1" }))
        .await;
    assert_eq!(u1["result"]["pad_count"], 4, "{u1}");
    assert!(u1["result"]["pads"].to_string().contains("+3V3"), "{u1}");
    let missing = mcp
        .call("pcb_get_footprint", json!({ "session_id": id, "reference": "U9" }))
        .await;
    assert_eq!(missing["ok"], false, "{missing}");

    // Phase 14.4: the full geometry. Every pad has a shape and a size; the through-hole connector's
    // pads have a drill; the courtyard is an outline; the reference is a visible text; the place of
    // each pad agrees with the summary listing.
    let full = mcp
        .call(
            "pcb_list_footprints",
            json!({ "session_id": id, "detail": "full", "include_pads": true, "references": ["J1", "U1"] }),
        )
        .await;
    assert_eq!(full["ok"], true, "{full}");
    assert_eq!(full["result"]["count"], 2, "only the named references: {full}");
    for f in full["result"]["footprints"].as_array().unwrap() {
        let detail = &f["detail"];
        let summary_pads = f["pads"].as_array().unwrap();
        let pads = detail["pads"].as_array().unwrap();
        assert_eq!(pads.len(), summary_pads.len(), "{f}");
        for pad in pads {
            assert!(
                pad["shape"].is_string() && pad["size"]["x"].as_f64().unwrap() > 0.0,
                "{pad}"
            );
            // (A number can be on two pads: the tab of a SOT-223 is a second pad 2.)
            let near = |p: &Value| {
                p["number"] == pad["number"]
                    && (p["at"]["x"].as_f64().unwrap() - pad["at"]["x"].as_f64().unwrap()).abs() < 0.01
                    && (p["at"]["y"].as_f64().unwrap() - pad["at"]["y"].as_f64().unwrap()).abs() < 0.01
            };
            assert!(
                summary_pads.iter().any(near),
                "{provider}: detail and summary agree on where pad {} is: {pad}",
                pad["number"]
            );
        }
        assert!(!detail["courtyard"].as_array().unwrap().is_empty(), "{f}");
        let reference = detail["texts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == "Reference")
            .unwrap_or_else(|| panic!("{provider}: no reference text in {detail}"));
        assert_eq!(reference["text"], f["reference"], "{reference}");
        assert!(reference["height"].as_f64().unwrap() > 0.0, "{reference}");
    }
    let j1_full = full["result"]["footprints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["reference"] == "J1")
        .unwrap();
    assert!(
        j1_full["detail"]["pads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["kind"] == "thru_hole" && p["drill"]["x"].as_f64().unwrap_or(0.0) > 0.3),
        "{provider}: the connector's pads are drilled: {j1_full}"
    );
    println!("DETAIL ({provider}) J1 pad {}", j1_full["detail"]["pads"][0]);
    println!("DETAIL ({provider}) J1 reference {}", j1_full["detail"]["texts"][0]);
    let one = mcp
        .call(
            "pcb_get_footprint",
            json!({ "session_id": id, "reference": "U1", "detail": "full" }),
        )
        .await;
    assert_eq!(one["result"]["detail"]["pads"].as_array().unwrap().len(), 4, "{one}");
    let bad = mcp
        .call(
            "pcb_list_footprints",
            json!({ "session_id": id, "detail": "everything" }),
        )
        .await;
    assert_eq!(bad["ok"], false, "{bad}");
    // A board with no outline and no drawings has none to list.
    let drawings = mcp.call("pcb_list_drawings", json!({ "session_id": id })).await;
    assert_eq!(drawings["ok"], true, "{drawings}");
    assert_eq!(drawings["result"]["shapes_matching"], 0, "{drawings}");

    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let gnd = nets["result"]["nets"]["GND"]["pads"].as_array().unwrap();
    assert!(gnd.len() >= 6, "{nets}");
    let tracks = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    assert_eq!(tracks["result"]["track_count"], 0, "{tracks}");
    // One call for every net, and several nets by name (Phase 25.5).
    let all = mcp
        .call("pcb_list_tracks", json!({ "session_id": id, "summary_only": true }))
        .await;
    assert_eq!(all["result"]["nets"], nets["result"]["count"], "{all}");
    assert!(all["result"]["tracks"].is_null(), "{all}");
    let two = mcp
        .call("pcb_list_tracks", json!({ "session_id": id, "nets": ["GND", "+3V3"] }))
        .await;
    assert_eq!(two["result"]["by_net"].as_array().unwrap().len(), 2, "{two}");
    let bad = mcp
        .call("pcb_list_tracks", json!({ "session_id": id, "nets": ["NOPE"] }))
        .await;
    assert_eq!(bad["ok"], false, "{bad}");

    let drc = mcp.call("pcb_run_drc", json!({ "session_id": id })).await;
    assert_eq!(drc["ok"], true, "{drc}");
    assert_eq!(drc["result"]["errors"], 1, "the missing outline: {drc}");
    assert!(drc["result"]["by_type"]["invalid_outline"] == 1, "{drc}");
    assert!(
        drc["result"]["unrouted"].as_u64().unwrap() >= 10,
        "nothing is routed yet: {drc}"
    );

    let render = mcp
        .call("pcb_render", json!({ "session_id": id, "width": 800, "height": 500 }))
        .await;
    assert_eq!(render["ok"], true, "{render}");

    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    assert_eq!(review["ok"], true, "{review}");
    let codes = review["result"]["issues"].to_string();
    assert!(codes.contains("NO_OUTLINE"), "{review}");
    assert!(
        !codes.contains("NO_FOOTPRINT_FOR_PART"),
        "every part has its footprint: {review}"
    );
    assert!(review["result"]["schematic_compared"].is_string(), "{review}");
    assert_eq!(review["result"]["drc"]["errors"], 1, "{review}");
    println!("BOARD REVIEW ({provider}): {}", review["result"]["issues"]);

    // A file session cannot update from the schematic.
    let update = mcp
        .call("pcb_update_from_schematic_plan", json!({ "session_id": id }))
        .await;
    if provider == "file" {
        assert_eq!(update["ok"], false, "{update}");
    } else {
        assert_eq!(
            update["result"]["new_footprints"], 0,
            "the board already has everything: {update}"
        );
    }
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
}

/// An empty board is updated from its schematic: planned (nothing changes), applied, verified
/// against the netlist, saved, and read back.
#[tokio::test]
async fn live_board_is_updated_from_the_schematic() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("update", true);
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let before = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(before["result"]["counts"]["footprints"], 0, "{before}");
    let early = mcp.call("pcb_review", json!({ "session_id": id })).await;
    assert!(
        early["result"]["issues"].to_string().contains("NO_FOOTPRINTS"),
        "{early}"
    );

    let plan = mcp
        .call("pcb_update_from_schematic_plan", json!({ "session_id": id }))
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    assert_eq!(plan["result"]["new_footprints"], 11, "{plan}");
    assert!(plan["result"]["report"].as_str().unwrap().contains("Add R3"), "{plan}");
    // Planning changed nothing.
    let still = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(still["result"]["counts"]["footprints"], 0, "{still}");

    let key = format!("pcb-update-{}", std::process::id());
    let refused = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": false, "idempotency_key": key }),
        )
        .await;
    assert_eq!(refused["error"]["code"], "INVALID_ARGUMENT", "{refused}");
    let applied = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": key }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["footprints_on_board"], 11, "{applied}");
    let again = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": format!("{key}-2") }),
        )
        .await;
    assert_eq!(again["ok"], false, "a plan is applied once: {again}");

    // The live board has them; the file does not until it is saved.
    let after = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(after["result"]["counts"]["footprints"], 11, "{after}");
    assert_eq!(after["result"]["status"]["unsaved_changes"], true, "{after}");
    let close = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(close["ok"], false, "unsaved changes refuse a close: {close}");
    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let replanned = mcp
        .call("pcb_update_from_schematic_plan", json!({ "session_id": id }))
        .await;
    assert_eq!(
        replanned["result"]["new_footprints"], 0,
        "nothing is left to add: {replanned}"
    );
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");

    // Read back from the file by a second session.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let fid = file["result"]["session_id"].clone();
    let info = mcp.call("pcb_info", json!({ "session_id": fid })).await;
    assert_eq!(info["result"]["counts"]["footprints"], 11, "{info}");
    let review = mcp.call("pcb_review", json!({ "session_id": fid })).await;
    assert!(
        !review["result"]["issues"].to_string().contains("NO_FOOTPRINT_FOR_PART"),
        "{review}"
    );
    assert!(
        !review["result"]["issues"].to_string().contains("FOOTPRINT_DIFFERS"),
        "{review}"
    );
}

/// Against a real KiCad 11 PCB editor: read the board, run DRC, review it, and plan an update from
/// the schematic (a dry run). Open a **copy** of a project in the PCB Editor, press "KiCad AI:
/// connect" there, then run with THINGSVU_GUI_PCB=1.
#[tokio::test]
async fn gui_pcb_demo() {
    if std::env::var("THINGSVU_GUI_PCB").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_PCB=1 with a registered KiCad PCB editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    println!("GUI PCB {}", opened["result"]["document"]);
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    println!("GUI PCB INFO {}", info["result"]);
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    println!("GUI PCB REVIEW {}", review["result"]["issues"]);
    println!("GUI PCB DRC {}", review["result"]["drc"]);
    let plan = mcp
        .call("pcb_update_from_schematic_plan", json!({ "session_id": id }))
        .await;
    println!("GUI PCB UPDATE PLAN {plan}");
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: nothing was changed");
}

/// Applies a board plan and returns the result.
async fn apply_board(mcp: &mut Mcp, id: &Value, plan: &Value, key: &str) -> Value {
    mcp.call(
        "pcb_apply_plan",
        json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": key }),
    )
    .await
}

fn footprint<'a>(list: &'a Value, reference: &str) -> &'a Value {
    list["result"]["footprints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["reference"] == reference)
        .unwrap_or_else(|| panic!("no {reference} in {list}"))
}

/// Where a board's only keep-out is, as `pcb_mechanical_info` has it: left, top, right, bottom.
async fn keep_out_box(mcp: &mut Mcp, id: &Value) -> [f64; 4] {
    let info = mcp.call("pcb_mechanical_info", json!({ "session_id": id })).await;
    let areas = info["result"]["keepouts"]
        .as_array()
        .unwrap_or_else(|| panic!("no keep-outs in {info}"));
    assert_eq!(areas.len(), 1, "{info}");
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in areas[0]["polygon"].as_array().unwrap() {
        let (x, y) = (p[0].as_f64().unwrap(), p[1].as_f64().unwrap());
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    b.map(|v| (v * 1000.0).round() / 1000.0)
}

/// The keep-out inside a footprint (a module's antenna) goes where the footprint goes: moved,
/// turned, and flipped.
#[tokio::test]
async fn live_a_keep_out_moves_with_its_footprint() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("keep-out", false);
    let module = r#"(footprint "rf:Module" (layer "F.Cu") (uuid "11111111-2222-4333-8444-555555555555")
        (transform (translate 60 60) (rotate 0) (scale 1 1))
        (property "Reference" "U9" (at 0 9 0) (layer "F.SilkS")) (attr smd)
        (pad "1" smd rect (at -5.9 -1.3) (size 0.8 0.4) (layers "F.Cu" "F.Mask" "F.Paste"))
        (zone (layers "F.Cu" "B.Cu") (name "antenna") (hatch edge 0.5) (connect_pads (clearance 0)) (min_thickness 0.25)
          (keepout (tracks not_allowed) (vias not_allowed) (pads not_allowed) (copperpour not_allowed) (footprints not_allowed))
          (fill (thermal_gap 0.5) (thermal_bridge_width 0.5))
          (polygon (pts (xy 6.6 -2.9) (xy -6.6 -2.9) (xy -6.6 -8.3) (xy 6.6 -8.3)))))"#;
    let board = std::fs::read_to_string(&pcb).unwrap();
    let board = board.trim_end().strip_suffix(')').unwrap();
    std::fs::write(&pcb, format!("{board}\n{module}\n)\n")).unwrap();

    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("keep-out-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    assert_eq!(keep_out_box(&mut mcp, &id).await, [53.4, 51.7, 66.6, 57.1]);

    for (step, to, want) in [
        (
            "move",
            json!({ "reference": "U9", "x_mm": 100, "y_mm": 80 }),
            [93.4, 71.7, 106.6, 77.1],
        ),
        // The antenna, above the module's middle, is right of it after a turn by -90 degrees.
        (
            "turn",
            json!({ "reference": "U9", "x_mm": 120, "y_mm": 70, "rotation_deg": -90 }),
            [122.9, 63.4, 128.3, 76.6],
        ),
    ] {
        let plan = mcp
            .call("pcb_move_plan", json!({ "session_id": id, "moves": [to] }))
            .await;
        let applied = apply_board(&mut mcp, &id, &plan, &key(step)).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        assert_eq!(keep_out_box(&mut mcp, &id).await, want, "{step}");
    }
    // A flip mirrors it with the pads, and a move of the flipped module takes it along.
    let plan = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "U9", "side": "back" }] }),
        )
        .await;
    let applied = apply_board(&mut mcp, &id, &plan, &key("flip")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let flipped = keep_out_box(&mut mcp, &id).await;
    println!("FLIPPED {flipped:?}");
    let plan = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "U9", "dx_mm": -20, "dy_mm": 5 }] }),
        )
        .await;
    let applied = apply_board(&mut mcp, &id, &plan, &key("back")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let [l, t, r, b] = flipped;
    let moved = keep_out_box(&mut mcp, &id).await;
    for (now, want) in moved.iter().zip([l - 20.0, t + 5.0, r - 20.0, b + 5.0]) {
        assert!((now - want).abs() < 0.002, "{flipped:?} {moved:?}");
    }
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// An outline with mounting holes, then footprints moved, turned, flipped, and locked; each plan
/// applied, read back, saved, and read again from the file.
#[tokio::test]
async fn live_board_outline_and_moves() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("edit", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-edit-{n}-{}", std::process::id());

    // A file session only reads.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let refused = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": file["result"]["session_id"] }),
        )
        .await;
    assert_eq!(refused["error"]["code"], "FEATURE_UNAVAILABLE", "{refused}");
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;

    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    // 40 x 30 mm, rounded, centred on the parts, a hole in each corner.
    let plan = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 40, "height_mm": 30, "corner_radius_mm": 2,
                    "mounting_holes": "corners", "hole_inset_mm": 3.5 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    println!("OUTLINE PLAN {}", plan["result"]);
    let ops = plan["result"]["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 5, "an outline and four holes: {plan}");
    assert_eq!(ops[0]["outline"]["width"], 40.0, "{plan}");
    assert_eq!(plan["result"]["after"]["outside_outline"], json!([]), "{plan}");
    let outline = ops[0]["outline"].clone();
    let applied = apply_board(&mut mcp, &id, &plan, &key("outline")).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(
        applied["result"]["report"]["placed"],
        json!(["H1", "H2", "H3", "H4"]),
        "{applied}"
    );
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert!(
        (info["result"]["outline"]["width"].as_f64().unwrap() - 40.05).abs() < 0.02,
        "{info}"
    );
    assert_eq!(info["result"]["counts"]["footprints"], 15, "{info}");

    // A second outline is refused unless it replaces the first.
    let again = mcp.call("pcb_outline_plan", json!({ "session_id": id })).await;
    assert_eq!(again["ok"], false, "{again}");
    let replace = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "replace": true, "margin_mm": 3 }),
        )
        .await;
    assert_eq!(replace["ok"], true, "{replace}");
    assert_eq!(
        replace["result"]["operations"][0]["op"], "remove_outline_drawing",
        "{replace}"
    );

    // Moves: R3 turned and placed, C1 to the back, U1 shifted and locked.
    let before = mcp
        .call("pcb_list_footprints", json!({ "session_id": id, "include_pads": true }))
        .await;
    let u1_before = footprint(&before, "U1")["at"].clone();
    let plan = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [
                { "reference": "R3", "x_mm": 22, "y_mm": 4, "rotation_deg": 90 },
                { "reference": "C1", "side": "back" },
                { "reference": "U1", "dx_mm": 1, "dy_mm": 0, "lock": true }
            ] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    println!("MOVE PLAN {}", plan["result"]);
    let applied = apply_board(&mut mcp, &id, &plan, &key("move")).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["report"]["flipped"], json!(["C1"]), "{applied}");
    let after = mcp
        .call("pcb_list_footprints", json!({ "session_id": id, "include_pads": true }))
        .await;
    let r3 = footprint(&after, "R3");
    assert_eq!(r3["at"], json!({ "x": 22.0, "y": 4.0 }), "{r3}");
    assert_eq!(r3["rotation_deg"], 90.0, "{r3}");
    // Turned 90°: the pads are one above the other, about the new place.
    let pads = r3["pads"].as_array().unwrap();
    assert!((pads[0]["at"]["x"].as_f64().unwrap() - 22.0).abs() < 0.01, "{r3}");
    assert!((pads[1]["at"]["x"].as_f64().unwrap() - 22.0).abs() < 0.01, "{r3}");
    assert!(
        (pads[0]["at"]["y"].as_f64().unwrap() - pads[1]["at"]["y"].as_f64().unwrap()).abs() > 1.0,
        "{r3}"
    );
    assert_eq!(footprint(&after, "C1")["side"], "back");
    let u1 = footprint(&after, "U1");
    assert_eq!(u1["locked"], true, "{u1}");
    assert!(
        (u1["at"]["x"].as_f64().unwrap() - u1_before["x"].as_f64().unwrap() - 1.0).abs() < 0.011,
        "{u1}"
    );

    // A locked footprint stays unless the move allows it.
    let locked = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "U1", "dx_mm": 2, "dy_mm": 0 }] }),
        )
        .await;
    assert_eq!(locked["ok"], false, "{locked}");
    let unknown = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "U9", "x_mm": 2, "y_mm": 0 }] }),
        )
        .await;
    assert_eq!(unknown["ok"], false, "{unknown}");
    // A plan made before another change is stale.
    let stale = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "D1", "dx_mm": 1, "dy_mm": 0 }] }),
        )
        .await;
    let other = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "D2", "dx_mm": 1, "dy_mm": 0 }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &other, &key("d2")).await["result"]["verified"],
        true
    );
    let late = apply_board(&mut mcp, &id, &stale, &key("d1")).await;
    assert_eq!(late["error"]["code"], "STALE_PLAN", "{late}");

    let drc = mcp.call("pcb_run_drc", json!({ "session_id": id })).await;
    assert_eq!(
        drc["result"]["by_type"]["invalid_outline"],
        Value::Null,
        "the outline is closed: {drc}"
    );
    println!("DRC AFTER EDITS {}", drc["result"]["by_type"]);
    let render = mcp
        .call("pcb_render", json!({ "session_id": id, "width": 800, "height": 500 }))
        .await;
    assert_eq!(render["ok"], true, "{render}");

    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    mcp.call("pcb_close", json!({ "session_id": id })).await;

    // The file says the same.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let fid = file["result"]["session_id"].clone();
    let info = mcp.call("pcb_info", json!({ "session_id": fid })).await;
    assert_eq!(info["result"]["outline"]["width"], outline["width"], "{info}");
    let list = mcp
        .call(
            "pcb_list_footprints",
            json!({ "session_id": fid, "include_pads": true }),
        )
        .await;
    assert_eq!(footprint(&list, "R3")["pads"], r3["pads"], "{list}");
    // The pads' copper is known on both sides and turned with the part: an 0603 pad is 0.8 mm wide
    // and 0.95 mm tall at 0°, so 0.95 x 0.8 at 90°.
    let copper = &r3["pads"][0]["copper"];
    assert_eq!(
        (copper["width"].as_f64(), copper["height"].as_f64()),
        (Some(0.95), Some(0.8)),
        "{r3}"
    );
    assert_eq!(r3["pads"][0]["layers"], json!(["F.Cu"]), "{r3}");
    assert_eq!(
        footprint(&list, "H4")["library_id"],
        "MountingHole:MountingHole_3.2mm_M3"
    );
    assert_eq!(footprint(&list, "U1")["locked"], true);
}

/// Against a real KiCad 11 PCB editor: an outline around the parts and one part turned, each one
/// undo step. Open a **copy** of a project in the PCB Editor, press "KiCad AI: connect" there,
/// then run with THINGSVU_GUI_PCB_EDIT=1.
#[tokio::test]
async fn gui_pcb_edit_demo() {
    if std::env::var("THINGSVU_GUI_PCB_EDIT").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_PCB_EDIT=1 with a registered KiCad PCB editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let key = |n: &str| format!("gui-pcb-edit-{n}-{}", std::process::id());
    let plan = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "margin_mm": 3, "corner_radius_mm": 1, "replace": true }),
        )
        .await;
    println!("GUI OUTLINE PLAN {plan}");
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("outline")).await;
    println!("GUI OUTLINE APPLY {applied}");
    let list = mcp.call("pcb_list_footprints", json!({ "session_id": id })).await;
    let first = list["result"]["footprints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["locked"] == false)
        .expect("an unlocked footprint")["reference"]
        .clone();
    let plan = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": first, "rotate_by_deg": 90 }] }),
        )
        .await;
    println!("GUI MOVE PLAN {plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("move")).await;
    println!("GUI MOVE APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: {first} is turned and the board has an outline; Ctrl+Z twice undoes both");
}

/// The regulator board as KiCad leaves it after an update from the schematic (footprints stacked
/// near the origin): an outline with holes, then every footprint placed, applied, read back,
/// reviewed, and saved.
#[tokio::test]
async fn live_board_is_placed() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("place", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-place-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    let early = mcp.call("pcb_place_plan", json!({ "session_id": id })).await;
    assert_eq!(early["ok"], false, "no outline yet: {early}");

    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "corner_radius_mm": 1.5,
                    "origin": { "x_mm": 100, "y_mm": 80 }, "mounting_holes": "corners", "hole_inset_mm": 3.5 }),
        )
        .await;
    assert_eq!(outline["ok"], true, "{outline}");
    let applied = apply_board(&mut mcp, &id, &outline, &key("outline")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    let plan = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let measured = &plan["result"]["measured"];
    println!("PLACE MEASURED {measured}");
    println!("PLACE WARNINGS {}", plan["result"]["warnings"]);
    assert_eq!(measured["main_ic"], "U1", "{measured}");
    assert_eq!(measured["after"]["overlapping_pairs"], json!([]), "{measured}");
    assert_eq!(measured["after"]["outside_outline"], json!([]), "{measured}");
    assert_eq!(
        measured["before"]["outside_outline"].as_array().unwrap().len(),
        11,
        "everything starts clustered at the origin, away from the outline: {measured}"
    );
    for h in ["H1", "H2", "H3", "H4"] {
        assert!(measured["fixed"].to_string().contains(h), "holes stay: {measured}");
    }
    assert_eq!(
        plan["result"]["operations"].as_array().unwrap().len(),
        11,
        "every part moves: {plan}"
    );
    let applied = apply_board(&mut mcp, &id, &plan, &key("place")).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(
        applied["result"]["measured_after"]["overlapping_pairs"],
        json!([]),
        "{applied}"
    );

    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let codes = review["result"]["issues"].to_string();
    println!("REVIEW AFTER PLACING {}", review["result"]["issues"]);
    for code in [
        "FOOTPRINTS_OVERLAP",
        "OUTSIDE_OUTLINE",
        "DECOUPLING_FAR",
        "CONNECTOR_FAR_FROM_EDGE",
        "NO_OUTLINE",
    ] {
        assert!(!codes.contains(code), "{code}: {review}");
    }
    let drc = &review["result"]["drc"];
    println!("DRC AFTER PLACING {}", drc["by_type"]);
    assert_eq!(drc["by_type"]["courtyards_overlap"], Value::Null, "{drc}");
    assert_eq!(drc["by_type"]["invalid_outline"], Value::Null, "{drc}");
    let list = mcp.call("pcb_list_footprints", json!({ "session_id": id })).await;
    let j1 = footprint(&list, "J1");
    assert!(
        j1["courtyard"]["min"]["x"].as_f64().unwrap() < 101.0,
        "J1 on the left edge: {j1}"
    );

    let render = mcp
        .call("pcb_render", json!({ "session_id": id, "width": 800, "height": 600 }))
        .await;
    assert_eq!(render["ok"], true, "{render}");
    if let Ok(dir) = std::env::var("THINGSVU_SAVE_RENDER") {
        use base64::Engine;
        let response = mcp
            .request(
                "tools/call",
                json!({ "name": "pcb_render", "arguments": { "session_id": id, "width": 1200, "height": 900 } }),
            )
            .await;
        let data = response["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["type"] == "image")
            .unwrap()["data"]
            .as_str()
            .unwrap()
            .to_owned();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("placed-board.png"), bytes).unwrap();
    }

    // Placing again changes little: the board is already placed.
    let again = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    println!(
        "PLACE AGAIN {} operations",
        again["result"]["operations"].as_array().map(|a| a.len()).unwrap_or(0)
    );

    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let fid = file["result"]["session_id"].clone();
    let review = mcp.call("pcb_review", json!({ "session_id": fid })).await;
    assert!(
        !review["result"]["issues"].to_string().contains("FOOTPRINTS_OVERLAP"),
        "{review}"
    );
}

/// Against a real KiCad 11 PCB editor: every unlocked footprint placed inside the outline, one undo
/// step. Open a **copy** of a project that has an outline in the PCB Editor, press "KiCad AI:
/// connect" there, then run with THINGSVU_GUI_PCB_PLACE=1.
#[tokio::test]
async fn gui_pcb_place_demo() {
    if std::env::var("THINGSVU_GUI_PCB_PLACE").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_PCB_PLACE=1 with a registered KiCad PCB editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    // A board whose outline was deleted (select all, delete) gets one sized from the parts: about
    // three times their courtyard area, 4:3, centred on them.
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    if info["result"]["outline"].is_null() {
        let list = mcp.call("pcb_list_footprints", json!({ "session_id": id })).await;
        let area: f64 = list["result"]["footprints"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|f| Some(f["courtyard"]["width"].as_f64()? * f["courtyard"]["height"].as_f64()?))
            .sum();
        let width = ((area * 3.0 * 4.0 / 3.0).sqrt().max(20.0) / 5.0).ceil() * 5.0;
        let height = ((width * 3.0 / 4.0) / 5.0).ceil() * 5.0;
        let outline = mcp
            .call(
                "pcb_outline_plan",
                json!({ "session_id": id, "width_mm": width, "height_mm": height, "corner_radius_mm": 1 }),
            )
            .await;
        println!(
            "GUI NO OUTLINE: adding {width} x {height} mm: {}",
            outline["result"]["operations"]
        );
        assert_eq!(outline["ok"], true, "{outline}");
        let applied = apply_board(
            &mut mcp,
            &id,
            &outline,
            &format!("gui-pcb-outline-{}", std::process::id()),
        )
        .await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
    }
    let plan = mcp.call("pcb_place_plan", json!({ "session_id": id })).await;
    println!("GUI PLACE PLAN {}", plan["result"]["measured"]);
    println!("GUI PLACE WARNINGS {}", plan["result"]["warnings"]);
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &format!("gui-pcb-place-{}", std::process::id())).await;
    println!("GUI PLACE APPLY {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    println!("GUI REVIEW AFTER PLACING {}", review["result"]["issues"]);
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: the footprints are placed; Ctrl+Z undoes it (and once more the outline, if one was added)");
}

/// The placed regulator board gets tracks: every two-pad net routed pad to pad where a simple path
/// is clear, and one route through a via; DRC before and after, read back, saved.
#[tokio::test]
async fn live_board_is_routed() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("route", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-route-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // Refusals: two nets, an unknown pad, no layer in common.
    let short = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [{ "points": [{ "pad": "U1.1" }, { "pad": "U1.2" }] }] }),
        )
        .await;
    assert_eq!(short["ok"], false, "{short}");
    assert!(short["error"]["message"].as_str().unwrap().contains("short"), "{short}");
    let unknown = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [{ "points": [{ "pad": "U1.1" }, { "pad": "U9.2" }] }] }),
        )
        .await;
    assert_eq!(unknown["ok"], false, "{unknown}");

    // Every net with two pads, pad to pad; keep the ones a simple path can do.
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let mut routable = Vec::new();
    for (name, net) in nets["result"]["nets"].as_object().unwrap() {
        let pads = net["pads"].as_array().unwrap();
        if pads.len() != 2 {
            continue;
        }
        let route = json!({ "points": [{ "pad": pads[0] }, { "pad": pads[1] }] });
        let one = mcp
            .call("pcb_route_plan", json!({ "session_id": id, "routes": [route.clone()] }))
            .await;
        println!(
            "ROUTE {name}: {}",
            if one["ok"] == true {
                one["result"]["measured"]["routes"][0].to_string()
            } else {
                one["error"]["message"].to_string()
            }
        );
        if one["ok"] == true {
            routable.push(route);
        }
    }
    assert!(!routable.is_empty(), "at least one two-pad net has a simple path");

    // One route through a via: from a pad of the first routable net down on the back and back up.
    let all = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": routable }))
        .await;
    assert_eq!(all["ok"], true, "{all}");
    let tracks: usize = all["result"]["measured"]["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["segments"].as_u64().unwrap() as usize)
        .sum();
    let applied = apply_board(&mut mcp, &id, &all, &key("routes")).await;
    println!("ROUTE APPLY {}", applied["result"]["drc"]);
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let drc = &applied["result"]["drc"];
    assert!(
        drc["unrouted_after"].as_u64().unwrap() < drc["unrouted_before"].as_u64().unwrap(),
        "{drc}"
    );
    assert!(
        drc["errors_after"].as_u64().unwrap() <= drc["errors_before"].as_u64().unwrap(),
        "{drc}"
    );

    // A via route on GND: a free spot on the front, down to the back, along, and back up.
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    let o = &info["result"]["outline"];
    let (x0, y0) = (o["min"]["x"].as_f64().unwrap(), o["min"]["y"].as_f64().unwrap());
    let (x1, y1) = (o["max"]["x"].as_f64().unwrap(), o["max"]["y"].as_f64().unwrap());
    let via_route = json!({ "net": "GND", "points": [
        { "x_mm": x1 - 4.0, "y_mm": y0 + 4.0, "layer": "F.Cu" },
        { "x_mm": x1 - 4.0, "y_mm": y0 + 7.0, "layer": "B.Cu" },
        { "x_mm": x1 - 8.0, "y_mm": y0 + 7.0, "layer": "F.Cu" },
        { "x_mm": x1 - 8.0, "y_mm": y0 + 4.0 }
    ] });
    let _ = (x0, y1);
    let plan = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": [via_route] }))
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["measured"]["routes"][0]["vias"], 2, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("via")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let listed = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let vias = listed["result"]["vias"].as_array().unwrap();
    assert_eq!(vias.len(), 2, "{listed}");
    assert!(
        vias.iter().all(|v| v["diameter"] == 0.6 && v["drill"] == 0.3),
        "{listed}"
    );

    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    mcp.call("pcb_close", json!({ "session_id": id })).await;
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let fid = file["result"]["session_id"].clone();
    let listed = mcp.call("pcb_list_tracks", json!({ "session_id": fid })).await;
    assert_eq!(
        listed["result"]["track_count"].as_u64().unwrap() as usize,
        tracks + 3,
        "{listed}"
    );
}

/// Against a real KiCad 11 PCB editor: every two-pad net that a simple path can reach is routed,
/// one undo step, with DRC before and after. Open a **copy** of a placed board in the PCB Editor,
/// press "KiCad AI: connect" there, then run with THINGSVU_GUI_PCB_ROUTE=1.
#[tokio::test]
async fn gui_pcb_route_demo() {
    if std::env::var("THINGSVU_GUI_PCB_ROUTE").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_PCB_ROUTE=1 with a registered KiCad PCB editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let mut routes = Vec::new();
    for (name, net) in nets["result"]["nets"].as_object().unwrap() {
        let pads = net["pads"].as_array().unwrap();
        if pads.len() != 2 || net["tracks"] != 0 {
            continue;
        }
        let route = json!({ "points": [{ "pad": pads[0] }, { "pad": pads[1] }] });
        let one = mcp
            .call("pcb_route_plan", json!({ "session_id": id, "routes": [route.clone()] }))
            .await;
        println!(
            "GUI ROUTE {name}: {}",
            if one["ok"] == true {
                "clear"
            } else {
                one["error"]["message"].as_str().unwrap_or("")
            }
        );
        if one["ok"] == true {
            routes.push(route);
        }
    }
    assert!(
        !routes.is_empty(),
        "no two-pad net has a clear simple path; place the parts first"
    );
    let plan = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": routes }))
        .await;
    let applied = apply_board(&mut mcp, &id, &plan, &format!("gui-pcb-route-{}", std::process::id())).await;
    println!(
        "GUI ROUTE APPLY verified {} unrouted {} -> {}, errors {} -> {}",
        applied["result"]["verified"],
        applied["result"]["drc"]["unrouted_before"],
        applied["result"]["drc"]["unrouted_after"],
        applied["result"]["drc"]["errors_before"],
        applied["result"]["drc"]["errors_after"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: the tracks are on the board; Ctrl+Z undoes them");
}

/// The placed and partly routed regulator board gets a ground pour on both layers: planned,
/// created, refilled, read back, and checked with DRC; a second pour is refused unless it replaces.
#[tokio::test]
async fn live_board_gets_a_ground_pour() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("zone", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-zone-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "corner_radius_mm": 1,
                    "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    let plan = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND" }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    println!("ZONE PLAN {}", plan["result"]["measured"]);
    let zone = &plan["result"]["measured"]["zones"][0];
    assert_eq!(zone["layers"], json!(["F.Cu", "B.Cu"]), "{plan}");
    assert!(
        zone["pads_inside"].as_array().unwrap().len() >= 6,
        "every GND pad is inside: {plan}"
    );
    assert_eq!(plan["result"]["operations"][0]["clearance"], 0.2, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("gnd")).await;
    println!(
        "ZONE APPLY {} {}",
        applied["result"]["report"], applied["result"]["drc"]["after"]["by_type"]
    );
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["report"]["refilled"], true, "{applied}");
    let drc = &applied["result"]["drc"];
    assert!(
        drc["unrouted_after"].as_u64().unwrap() < drc["unrouted_before"].as_u64().unwrap(),
        "the pour connects GND: {drc}"
    );
    let unrouted_gnd = drc["after"]["unrouted_items"].to_string().matches("[GND]").count();
    assert_eq!(unrouted_gnd, 0, "no GND pad is left unconnected: {drc}");

    // A second GND pour is refused unless it replaces the first.
    let again = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND", "layers": ["B.Cu"] }] }),
        )
        .await;
    assert_eq!(again["ok"], false, "{again}");
    let replace = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND", "layers": ["B.Cu"], "replace": true, "name": "GND back" }] }),
        )
        .await;
    assert_eq!(replace["ok"], true, "{replace}");
    assert_eq!(replace["result"]["operations"][0]["op"], "remove_zone", "{replace}");
    let applied = apply_board(&mut mcp, &id, &replace, &key("replace")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let listed = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let zones = listed["result"]["zones"].as_array().unwrap();
    assert_eq!(zones.len(), 1, "{listed}");
    assert_eq!(zones[0]["name"], "GND back", "{listed}");
    let bad = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "NOPE" }] }),
        )
        .await;
    assert_eq!(bad["ok"], false, "{bad}");

    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    mcp.call("pcb_close", json!({ "session_id": id })).await;
    let text = std::fs::read_to_string(&pcb).unwrap();
    assert!(
        text.contains("\"GND back\"") && text.contains("filled_polygon"),
        "the pour is saved filled"
    );
    assert!(text.contains("(thermal_gap 0.5)") && text.contains("(min_thickness 0.25)"));
}

/// Against a real KiCad 11 PCB editor: a ground pour over the whole board on every copper layer.
/// Open a **copy** of a placed board in the PCB Editor, press "KiCad AI: connect" there, then run
/// with THINGSVU_GUI_PCB_ZONE=1.
#[tokio::test]
async fn gui_pcb_zone_demo() {
    if std::env::var("THINGSVU_GUI_PCB_ZONE").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_PCB_ZONE=1 with a registered KiCad PCB editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let plan = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND", "replace": true }] }),
        )
        .await;
    println!("GUI ZONE PLAN {plan}");
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &format!("gui-pcb-zone-{}", std::process::id())).await;
    println!(
        "GUI ZONE APPLY verified {} unrouted {} -> {}, errors {} -> {}",
        applied["result"]["verified"],
        applied["result"]["drc"]["unrouted_before"],
        applied["result"]["drc"]["unrouted_after"],
        applied["result"]["drc"]["errors_before"],
        applied["result"]["drc"]["errors_after"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: GND is poured; Ctrl+Z undoes the fill, a second Ctrl+Z the zone");
}

/// Against a real KiCad 11 PCB editor: the pre-export checks and the exports, from the live board.
/// Open a **copy** of a project in the PCB Editor (a routed board gets its files in `fab/` next to
/// it), press "KiCad AI: connect" there, then run with THINGSVU_GUI_PCB_EXPORT=1. Nothing in the
/// board changes.
#[tokio::test]
async fn gui_pcb_export_demo() {
    if std::env::var("THINGSVU_GUI_PCB_EXPORT").as_deref() != Ok("1") {
        eprintln!("skipped: set THINGSVU_GUI_PCB_EXPORT=1 with a registered KiCad PCB editor");
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let all = json!(["gerbers", "drill", "positions", "step", "pdf", "svg", "mechanical"]);
    let exported = mcp
        .call("pcb_export", json!({ "session_id": id, "outputs": all }))
        .await;
    println!("GUI EXPORT {}", exported["result_state"]);
    for check in exported["result"]["checks"].as_array().into_iter().flatten() {
        println!("  check {} {}: {}", check["id"], check["status"], check["message"]);
    }
    match exported["result_state"].as_str() {
        Some("done") => {
            println!("GUI EXPORT verification {}", exported["result"]["verification"]);
            assert!(exported["result"]["verification"]
                .as_array()
                .is_some_and(|v| !v.is_empty()));
        }
        Some("rejected") => println!(
            "GUI EXPORT refused by a check; nothing was written: {}",
            exported["result"]["blocking"]
        ),
        other => panic!("unexpected result {other:?}: {exported}"),
    }
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
}

/// The placed regulator board routed by Freerouting: planned (export, route, summary; nothing
/// changes), imported, read back, and checked with DRC. Needs KICAD_LIVE=1 and
/// THINGSVU_FREEROUTING (and THINGSVU_JAVA unless java is on the PATH).
#[tokio::test]
async fn live_board_is_autorouted() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1")
        || (std::env::var("THINGSVU_FREEROUTING").is_err() && std::env::var("THINGSVU_CONFIG").is_err())
    {
        eprintln!("skipped: set KICAD_LIVE=1 and THINGSVU_FREEROUTING (or THINGSVU_CONFIG naming a config.json)");
        return;
    }
    let pcb = board_fixture("autoroute", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-autoroute-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );
    // One track by hand, which the import will replace.
    let route = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [{ "points": [{ "pad": "J1.1" }, { "pad": "F1.1" }] }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &route, &key("route")).await["result"]["verified"],
        true
    );
    let before = mcp.call("pcb_list_footprints", json!({ "session_id": id })).await;

    let bad = mcp
        .call("pcb_autoroute_plan", json!({ "session_id": id, "passes": 0 }))
        .await;
    assert_eq!(bad["ok"], false, "{bad}");
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    println!(
        "AUTOROUTE PLAN router {} session {} replaces {} warnings {}",
        plan["result"]["router"],
        plan["result"]["session"]["segments"],
        plan["result"]["replaces"],
        plan["result"]["warnings"]
    );
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["router"]["unrouted"], 0, "{plan}");
    assert!(plan["result"]["session"]["segments"].as_u64().unwrap() > 10, "{plan}");
    // The track drawn by hand is protected in the router's file and written again as it is.
    assert_eq!(
        plan["result"]["replaces"]["tracks"], 0,
        "the hand-made track stays: {plan}"
    );
    assert_eq!(plan["result"]["replaces"]["unlocked_tracks_identical"], 1, "{plan}");
    // The board's minimum goes to the router, so nothing comes back narrower.
    let minimum = &plan["result"]["minimum_width"];
    assert!(minimum["mm"].as_f64().unwrap() > 0.0, "{plan}");
    println!("AUTOROUTE MINIMUM WIDTH {minimum}");
    assert!(
        plan["result"]["session"]["nets"].as_array().unwrap().iter().all(
            |n| n["segments"] == 0 || n["min_width_mm"].as_f64().unwrap() + 1e-6 >= minimum["mm"].as_f64().unwrap()
        ),
        "{plan}"
    );
    // Planning changed nothing.
    let tracks = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    assert_eq!(tracks["result"]["track_count"], 1, "{tracks}");

    let applied = apply_board(&mut mcp, &id, &plan, &key("import")).await;
    println!(
        "AUTOROUTE APPLY verified {} drc {} problems {}",
        applied["result"]["verified"],
        json!({ "unrouted": [applied["result"]["drc"]["unrouted_before"], applied["result"]["drc"]["unrouted_after"]], "errors": [applied["result"]["drc"]["errors_before"], applied["result"]["drc"]["errors_after"]], "by_type": applied["result"]["drc"]["after"]["by_type"] }),
        applied["result"]["problems"]
    );
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["drc"]["unrouted_after"], 0, "{applied}");
    // Counts by type before and after, and only what is new is listed.
    assert!(applied["result"]["drc"]["by_type_after"].is_object(), "{applied}");
    assert!(applied["result"]["drc"]["new_violations_total"].is_u64(), "{applied}");
    assert!(
        applied["result"]["drc"]["after"].get("violations").is_none(),
        "{applied}"
    );
    assert!(applied["result"]["dangling_vias_removed"].is_u64(), "{applied}");
    println!(
        "AUTOROUTE NEW VIOLATIONS {} dangling vias removed {}",
        applied["result"]["drc"]["new_violations_total"], applied["result"]["dangling_vias_removed"]
    );
    let after = mcp.call("pcb_list_footprints", json!({ "session_id": id })).await;
    assert_eq!(
        before["result"]["footprints"], after["result"]["footprints"],
        "no footprint moved"
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let again = apply_board(&mut mcp, &id, &plan, &key("again")).await;
    assert_eq!(again["ok"], false, "a plan is applied once: {again}");
    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let text = std::fs::read_to_string(&pcb).unwrap();
    assert!(text.matches("(segment").count() > 10, "the routes are saved");
}

/// Phase 14.2: routes can be made locked; a rip-up skips locked tracks unless they are named; a
/// width change and a lock change are read back; a clean-up removes what is left over.
#[tokio::test]
async fn live_tracks_are_edited() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("trackedit", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-trackedit-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // Route every two-pad net a simple path can do; the first one locked.
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let mut routes = Vec::new();
    for (_, net) in nets["result"]["nets"].as_object().unwrap() {
        let pads = net["pads"].as_array().unwrap();
        if pads.len() != 2 {
            continue;
        }
        let route = json!({ "points": [{ "pad": pads[0] }, { "pad": pads[1] }] });
        let one = mcp
            .call("pcb_route_plan", json!({ "session_id": id, "routes": [route.clone()] }))
            .await;
        if one["ok"] == true {
            routes.push(route);
        }
    }
    assert!(routes.len() >= 2, "two simple routes are needed");
    routes[0]["locked"] = json!(true);
    let plan = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": routes }))
        .await;
    let applied = apply_board(&mut mcp, &id, &plan, &key("route")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let listing = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let tracks = listing["result"]["tracks"].as_array().unwrap().clone();
    let locked: Vec<&Value> = tracks.iter().filter(|t| t["locked"] == true).collect();
    assert!(!locked.is_empty() && locked.len() < tracks.len(), "{listing}");
    let locked_ids: Vec<Value> = locked.iter().map(|t| t["id"].clone()).collect();

    // Refusals.
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "action": "delete" }),
        json!({ "session_id": id, "action": "delete", "select": { "nets": ["NOPE"] } }),
        json!({ "session_id": id, "action": "set_width", "select": { "all": true } }),
        json!({ "session_id": id, "action": "explode", "select": { "all": true } }),
    ] {
        let r = mcp.call("pcb_track_edit_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    // A rip-up of everything skips the locked tracks and says so.
    let rip = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "delete", "select": { "all": true } }),
        )
        .await;
    assert_eq!(rip["ok"], true, "{rip}");
    let skipped = rip["result"]["skipped_locked"].as_array().unwrap().len();
    assert_eq!(skipped, locked_ids.len(), "{rip}");
    assert!(!rip["result"]["per_net"].as_object().unwrap().is_empty(), "{rip}");
    let applied = apply_board(&mut mcp, &id, &rip, &key("rip")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert!(
        applied["result"]["drc"]["unrouted_after"].as_u64().unwrap() > 0,
        "{applied}"
    );
    let left = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let left_ids: Vec<Value> = left["result"]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].clone())
        .collect();
    assert_eq!(left_ids, locked_ids, "only the locked tracks are left: {left}");

    // A width that breaks DRC is rolled back, and the tracks are as they were (the restore puts
    // back an edit made in place, not only what was created or deleted).
    let before_widths = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["tracks"].clone();
    let huge = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "set_width", "width_mm": 6.0,
                    "select": { "ids": locked_ids, "tracks": true, "vias": false } }),
        )
        .await;
    assert_eq!(huge["ok"], true, "{huge}");
    let rolled = apply_board(&mut mcp, &id, &huge, &key("huge")).await;
    println!(
        "TRACKS ROLLBACK {} {}",
        rolled["result_state"], rolled["result"]["problems"]
    );
    assert_eq!(rolled["result"]["rollback"]["restored"], true, "{rolled}");
    let restored = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["tracks"].clone();
    assert_eq!(restored, before_widths, "the widths are back");

    // New width, then unlock, then delete by name.
    let wide = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "set_width", "width_mm": 0.4,
                    "select": { "ids": locked_ids, "tracks": true, "vias": false } }),
        )
        .await;
    assert_eq!(wide["ok"], true, "named locked tracks may be re-widened: {wide}");
    assert_eq!(
        apply_board(&mut mcp, &id, &wide, &key("wide")).await["result"]["verified"],
        true
    );
    let after = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    assert!(
        after["result"]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["width"] == 0.4 && t["locked"] == true),
        "{after}"
    );
    let unlock = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "unlock", "select": { "all": true } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &unlock, &key("unlock")).await["result"]["verified"],
        true
    );
    let after = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    assert!(
        after["result"]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["locked"] == false),
        "{after}"
    );
    // Nothing left to clean: refused with a reason.
    let clean = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "cleanup": ["dangling_vias", "zero_length", "duplicates"] }),
        )
        .await;
    assert_eq!(clean["ok"], false, "{clean}");
    assert!(
        clean["error"]["message"].as_str().unwrap().contains("nothing"),
        "{clean}"
    );
    // Everything goes now.
    let rip = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "delete", "select": { "all": true } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &rip, &key("rip2")).await["result"]["verified"],
        true
    );
    let none = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    assert_eq!(none["result"]["track_count"], 0, "{none}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 14.3: net classes, assignments, board minimums, and mask/paste margins are read and
/// changed without a file edit: through the API in a live session (saved with `pcb_save`), and in
/// the project file by a file session.
#[tokio::test]
async fn live_design_rules_are_planned_applied_and_read_back() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("rules", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-rules-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();

    let before = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    assert_eq!(before["ok"], true, "{before}");
    assert_eq!(before["result"]["net_classes"][0]["name"], "Default", "{before}");
    assert!(
        before["result"]["stackup"]["layers"].as_array().unwrap().len() >= 4,
        "{before}"
    );

    // Refusals.
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "remove_net_classes": ["Default"] }),
        json!({ "session_id": id, "net_classes": [{ "name": "Empty" }] }),
        json!({ "session_id": id, "assign": [{ "net": "NOPE", "class": "Default" }] }),
        json!({ "session_id": id, "assign": [{ "net": "GND", "class": "Ghost" }] }),
        json!({ "session_id": id, "net_classes": [{ "name": "X", "via_diameter_mm": 0.4, "via_drill_mm": 0.5 }] }),
    ] {
        let r = mcp.call("pcb_rules_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    let plan = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id,
                "net_classes": [{ "name": "Power", "track_width_mm": 0.5, "clearance_mm": 0.25,
                                  "via_diameter_mm": 0.8, "via_drill_mm": 0.4 }],
                "assign": [{ "net": "GND", "class": "Power" }, { "pattern": "/VBUS*", "class": "Power" }],
                "minimums": { "track_width_mm": 0.15, "hole_to_hole_mm": 0.25 },
                "mask_paste": { "mask_expansion_mm": 0.05, "paste_margin_ratio": -0.1 } }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["kind"], "rules");
    assert!(plan["result"]["changes"].as_array().unwrap().len() >= 10, "{plan}");
    // Planning changed nothing.
    let same = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    assert_eq!(same["result"]["net_classes"], before["result"]["net_classes"]);

    let applied = apply_board(&mut mcp, &id, &plan, &key("apply")).await;
    println!("RULES APPLY {}", applied["result"]);
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    let power = after["result"]["net_classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Power")
        .expect("the new class")
        .clone();
    assert_eq!(power["values_mm"]["track_width"], 0.5, "{after}");
    assert_eq!(power["values_mm"]["via_diameter"], 0.8, "{after}");
    assert_eq!(power["values_mm"]["via_drill"], 0.4, "{after}");
    assert!(power["nets"].to_string().contains("GND"), "{power}");
    assert!(power["nets"].to_string().contains("/VBUS"), "pattern: {power}");
    assert_eq!(after["result"]["minimums_mm"]["track_width"], 0.15, "{after}");
    assert_eq!(after["result"]["mask_paste_mm"]["paste_margin_ratio"], -0.1, "{after}");

    // Saved with the board.
    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let project = std::fs::read_to_string(std::path::Path::new(&pcb).with_extension("kicad_pro")).unwrap();
    assert!(
        project.contains("\"Power\"") && project.contains("\"min_track_width\": 0.15"),
        "{project}"
    );
    mcp.call("pcb_close", json!({ "session_id": id })).await;

    // A file session changes the project file: a class, an assignment, a minimum; with a backup.
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let fid = opened["result"]["session_id"].clone();
    let read = mcp.call("pcb_rules", json!({ "session_id": fid })).await;
    assert_eq!(read["ok"], true, "{read}");
    assert!(read["result"]["net_classes"].to_string().contains("Power"), "{read}");
    assert!(read["result"]["mask_paste_mm"].is_null(), "{read}");
    let mask = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": fid, "mask_paste": { "mask_expansion_mm": 0.1 } }),
        )
        .await;
    assert_eq!(mask["ok"], false, "mask margins are not in the project file: {mask}");
    let plan = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": fid,
                "net_classes": [{ "name": "Power", "track_width_mm": 0.6 }, { "name": "Signal", "track_width_mm": 0.2 }],
                "assign": [{ "net": "+3V3", "class": "Signal" }],
                "unassign": ["GND"],
                "minimums": { "copper_edge_mm": 0.4 } }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &fid, &plan, &key("file")).await;
    println!("RULES FILE APPLY {}", applied["result"]);
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let pro_path = std::path::Path::new(&pcb).with_extension("kicad_pro");
    assert!(
        pro_path.with_extension("kicad_pro.thingsvu-bak").is_file(),
        "a backup is kept"
    );
    let project = std::fs::read_to_string(&pro_path).unwrap();
    assert!(
        project.contains("\"Signal\"") && project.contains("\"min_copper_edge_clearance\": 0.4"),
        "{project}"
    );
    let read = mcp.call("pcb_rules", json!({ "session_id": fid })).await;
    let signal = read["result"]["net_classes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "Signal")
        .unwrap()
        .clone();
    assert!(signal["nets"].to_string().contains("+3V3"), "{read}");
    assert!(!read["result"]["assignments"].to_string().contains("GND"), "{read}");

    // An editor that has the board open blocks the change.
    let lock = std::path::Path::new(&pcb).with_file_name(format!(
        "~{}.lck",
        std::path::Path::new(&pcb).file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&lock, "{}").unwrap();
    let plan = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": fid, "minimums": { "copper_edge_mm": 0.3 } }),
        )
        .await;
    let blocked = apply_board(&mut mcp, &fid, &plan, &key("locked")).await;
    assert_eq!(blocked["error"]["code"], "DOCUMENT_OPEN_ELSEWHERE", "{blocked}");
    std::fs::remove_file(&lock).unwrap();
    mcp.call("pcb_close", json!({ "session_id": fid })).await;
}

/// Phase 14.5: a session says when the file on disk changed under it and when it holds unsaved
/// changes; a reload takes the file's version, refusing to drop changes unless told, and listing
/// them; a file session can be opened read-only on a file an editor has open.
#[tokio::test]
async fn live_board_freshness_and_reload() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("fresh", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-fresh-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    assert_eq!(opened["result"]["file_changed_on_disk"], false, "{opened}");
    assert_eq!(opened["result"]["unsaved_changes"], false, "{opened}");
    assert_eq!(opened["result"]["read_only"], false);

    // Another program changes the file: a line on Edge.Cuts.
    let text = std::fs::read_to_string(&pcb).unwrap();
    let cut = text.rfind(')').unwrap();
    let edited = format!(
        "{}\t(gr_line (start 1 1) (end 9 9) (stroke (width 0.1) (type solid)) (layer \"Edge.Cuts\") (uuid \"11111111-1111-4111-8111-111111111111\"))\n)\n",
        &text[..cut]
    );
    std::fs::write(&pcb, edited).unwrap();
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(info["result"]["status"]["file_changed_on_disk"], true, "{info}");
    assert!(
        info["result"]["status"]["freshness_note"]
            .as_str()
            .unwrap()
            .contains("pcb_reload"),
        "{info}"
    );
    let status = mcp.call("session_status", json!({})).await;
    assert_eq!(status["result"]["boards"][0]["file_changed_on_disk"], true, "{status}");
    let stale = mcp.call("pcb_list_drawings", json!({ "session_id": id })).await;
    assert_eq!(
        stale["result"]["shapes_matching"], 0,
        "the session still has the old board: {stale}"
    );

    // A plan made now is dropped by the reload.
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 30, "height_mm": 20, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(outline["ok"], true, "{outline}");
    let reloaded = mcp.call("pcb_reload", json!({ "session_id": id })).await;
    assert_eq!(reloaded["ok"], true, "{reloaded}");
    assert_eq!(reloaded["result"]["file_changed_on_disk"], true, "{reloaded}");
    assert_eq!(reloaded["result"]["had_unsaved_changes"], false, "{reloaded}");
    assert_eq!(reloaded["result"]["counts_after"]["drawings"], 1, "{reloaded}");
    let fresh = mcp.call("pcb_list_drawings", json!({ "session_id": id })).await;
    assert_eq!(fresh["result"]["shapes_matching"], 1, "the file's board: {fresh}");
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(info["result"]["status"]["file_changed_on_disk"], false, "{info}");
    let gone = apply_board(&mut mcp, &id, &outline, &key("old-plan")).await;
    assert_eq!(gone["ok"], false, "a plan from before the reload is gone: {gone}");

    // An unsaved change: the reload refuses and says what it would lose.
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 30, "height_mm": 20, "origin": { "x_mm": 100, "y_mm": 80 },
                    "replace": true, "mounting_holes": "corners" }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(info["result"]["status"]["unsaved_changes"], true, "{info}");
    let refused = mcp.call("pcb_reload", json!({ "session_id": id })).await;
    assert_eq!(refused["ok"], false, "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    println!("RELOAD REFUSED: {message}");
    assert!(
        message.contains("footprint") && message.contains("discard_unsaved"),
        "{refused}"
    );
    let drawings_before =
        mcp.call("pcb_list_drawings", json!({ "session_id": id })).await["result"]["shapes_matching"].clone();
    let dropped = mcp
        .call("pcb_reload", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
    assert_eq!(dropped["ok"], true, "{dropped}");
    assert_eq!(dropped["result"]["had_unsaved_changes"], true, "{dropped}");
    assert!(
        !dropped["result"]["dropped"].as_array().unwrap().is_empty(),
        "{dropped}"
    );
    let after = mcp.call("pcb_list_drawings", json!({ "session_id": id })).await;
    assert_eq!(
        drawings_before, 1,
        "the outline replaced the file's line: {drawings_before}"
    );
    assert_eq!(
        after["result"]["shapes"][0]["kind"], "line",
        "the file's line is back, the unsaved outline is gone: {after}"
    );
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(info["result"]["status"]["unsaved_changes"], false, "{info}");
    mcp.call("pcb_close", json!({ "session_id": id })).await;

    // A file session opened read-only works while an editor has the board open, and writes nothing.
    let lock = std::path::Path::new(&pcb).with_file_name(format!(
        "~{}.lck",
        std::path::Path::new(&pcb).file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&lock, "{}").unwrap();
    // A project file for the rules plan below to refuse to change.
    std::fs::write(
        std::path::Path::new(&pcb).with_extension("kicad_pro"),
        r#"{"board":{"design_settings":{"rules":{"min_clearance":0.0}}},"net_settings":{"classes":[{"name":"Default","clearance":0.2,"track_width":0.2,"priority":2147483647}],"meta":{"version":5},"netclass_assignments":{},"netclass_patterns":[]}}"#,
    )
    .unwrap();
    let bad = mcp
        .call(
            "pcb_open",
            json!({ "pcb_path": pcb, "provider": "headless", "read_only": true }),
        )
        .await;
    assert_eq!(bad["ok"], false, "read_only is for the file provider: {bad}");
    let ro = mcp
        .call(
            "pcb_open",
            json!({ "pcb_path": pcb, "provider": "file", "read_only": true }),
        )
        .await;
    assert_eq!(ro["ok"], true, "{ro}");
    assert_eq!(ro["result"]["read_only"], true, "{ro}");
    let rid = ro["result"]["session_id"].clone();
    let read = mcp.call("pcb_list_footprints", json!({ "session_id": rid })).await;
    assert_eq!(read["result"]["count"], 11, "{read}");
    let plan = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": rid, "minimums": { "copper_edge_mm": 0.3 } }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    std::fs::remove_file(&lock).unwrap();
    let blocked = apply_board(&mut mcp, &rid, &plan, &key("ro")).await;
    assert_eq!(blocked["error"]["code"], "READ_ONLY_MODE", "{blocked}");
    let reload = mcp.call("pcb_reload", json!({ "session_id": rid })).await;
    assert_eq!(reload["ok"], true, "a file session reloads trivially: {reload}");
    mcp.call("pcb_close", json!({ "session_id": rid })).await;
}

/// The same for a schematic: a headless session sees the file change and reloads it; a read-only
/// file session opens a schematic an editor has locked and refuses every change.
#[tokio::test]
async fn live_schematic_freshness_reload_and_read_only() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-fresh-sch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("regulator.kicad_sch");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/v11/regulator-with-notes/regulator.kicad_sch"),
        &schematic,
    )
    .unwrap();
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "headless" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["result"]["file_changed_on_disk"], false, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let value_of = |list: &Value, reference: &str| -> String {
        list["result"]["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["reference"] == reference)
            .map(|s| s["value"].as_str().unwrap().to_owned())
            .unwrap_or_default()
    };
    let list = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    let c = list["result"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["value"] == "10uF")
        .expect("a 10uF part")["reference"]
        .as_str()
        .unwrap()
        .to_owned();

    // Another program changes the value in the file.
    let text = std::fs::read_to_string(&schematic).unwrap();
    std::fs::write(
        &schematic,
        text.replacen("(property \"Value\" \"10uF\"", "(property \"Value\" \"22uF\"", 1),
    )
    .unwrap();
    let status = mcp.call("session_status", json!({ "session_id": id })).await;
    assert_eq!(status["result"]["file_changed_on_disk"], true, "{status}");
    assert!(
        status["result"]["freshness_note"]
            .as_str()
            .unwrap()
            .contains("session_reload"),
        "{status}"
    );
    let stale = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert_eq!(value_of(&stale, &c), "10uF", "the session still has the old document");

    let reloaded = mcp.call("session_reload", json!({ "session_id": id })).await;
    assert_eq!(reloaded["ok"], true, "{reloaded}");
    assert_eq!(reloaded["result"]["file_changed_on_disk"], true, "{reloaded}");
    let list = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert_eq!(value_of(&list, &c), "22uF", "the file's value: {list}");
    let status = mcp.call("session_status", json!({ "session_id": id })).await;
    assert_eq!(status["result"]["file_changed_on_disk"], false, "{status}");

    // An unsaved change is not dropped without being told.
    let set = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": id, "edits": [{ "reference": c, "fields": { "MPN": "X1" } }] }),
        )
        .await;
    assert_eq!(set["ok"], true, "{set}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": set["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("fresh-sch-{}", std::process::id()) }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    let refused = mcp.call("session_reload", json!({ "session_id": id })).await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("discard_unsaved"),
        "{refused}"
    );
    let dropped = mcp
        .call("session_reload", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
    assert_eq!(dropped["ok"], true, "{dropped}");
    assert_eq!(dropped["result"]["had_unsaved_changes"], true, "{dropped}");
    mcp.call("session_close", json!({ "session_id": id })).await;

    // Read-only on a locked file.
    let lock = dir.join("~regulator.kicad_sch.lck");
    std::fs::write(&lock, "{}").unwrap();
    let locked = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "file" }),
        )
        .await;
    assert_eq!(locked["error"]["code"], "DOCUMENT_OPEN_ELSEWHERE", "{locked}");
    assert!(
        locked["error"]["message"].as_str().unwrap().contains("read_only"),
        "{locked}"
    );
    let ro = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "file", "read_only": true }),
        )
        .await;
    assert_eq!(ro["ok"], true, "{ro}");
    assert_eq!(ro["result"]["read_only"], true, "{ro}");
    let rid = ro["result"]["session_id"].clone();
    let list = mcp.call("sch_list_symbols", json!({ "session_id": rid })).await;
    assert_eq!(value_of(&list, &c), "22uF", "{list}");
    let before = std::fs::read_to_string(&schematic).unwrap();
    let set = mcp
        .call(
            "sch_set_field",
            json!({ "session_id": rid, "symbol": c, "field": "value", "text": "33uF", "confirm": true }),
        )
        .await;
    assert_eq!(set["error"]["code"], "READ_ONLY_MODE", "{set}");
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        before,
        "nothing was written"
    );
    let bad = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "headless", "read_only": true }),
        )
        .await;
    assert_eq!(bad["ok"], false, "{bad}");
    std::fs::remove_file(&lock).unwrap();
    mcp.call("session_close", json!({ "session_id": rid })).await;
}

/// Phase 14.6: a checkpoint keeps the project (including a live board's unsaved changes); a
/// rip-up applied with `checkpoint` can be taken back; the diff says what changed in parts, nets,
/// tracks, and rules; a restore refuses over unsaved changes, takes its own checkpoint first, and
/// reloads the sessions.
#[tokio::test]
async fn live_checkpoints_keep_diff_and_restore() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("checkpoint", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-checkpoint-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );
    // Net rules and a few tracks, saved: the project as the user knows it.
    let rules = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id, "net_classes": [{ "name": "Power", "track_width_mm": 0.5 }],
                    "assign": [{ "net": "GND", "class": "Power" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &rules, &key("rules")).await["result"]["verified"],
        true
    );
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let mut routes = Vec::new();
    for (_, net) in nets["result"]["nets"].as_object().unwrap() {
        let pads = net["pads"].as_array().unwrap();
        if pads.len() == 2 {
            let route = json!({ "points": [{ "pad": pads[0] }, { "pad": pads[1] }] });
            let one = mcp
                .call("pcb_route_plan", json!({ "session_id": id, "routes": [route.clone()] }))
                .await;
            if one["ok"] == true {
                routes.push(route);
            }
        }
    }
    let plan = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": routes }))
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &plan, &key("route")).await["result"]["verified"],
        true
    );
    assert_eq!(mcp.call("pcb_save", json!({ "session_id": id })).await["ok"], true);
    let tracks_before = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["track_count"]
        .as_u64()
        .unwrap();
    assert!(tracks_before > 2);

    // A checkpoint by hand, and the list.
    let first = mcp
        .call(
            "checkpoint_create",
            json!({ "session_id": id, "label": "routed and saved" }),
        )
        .await;
    assert_eq!(first["ok"], true, "{first}");
    let first_id = first["result"]["checkpoint"]["id"].as_str().unwrap().to_owned();
    assert_eq!(first["result"]["checkpoint"]["unsaved_included"], false, "{first}");
    let files = first["result"]["checkpoint"]["files"].to_string();
    assert!(files.contains("kicad_pcb") && files.contains("kicad_pro"), "{first}");
    let none = mcp.call("checkpoint_create", json!({ "label": "no target" })).await;
    assert_eq!(none["ok"], false, "{none}");
    let bad_label = mcp
        .call("checkpoint_create", json!({ "session_id": id, "label": "x\ny" }))
        .await;
    assert_eq!(bad_label["ok"], false, "{bad_label}");

    // Identical to the project now.
    let same = mcp
        .call("checkpoint_diff", json!({ "session_id": id, "checkpoint": first_id }))
        .await;
    assert_eq!(same["result"]["identical"], true, "{same}");

    // A rip-up with a checkpoint taken by the apply.
    let rip = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "delete", "select": { "all": true } }),
        )
        .await;
    assert!(
        rip["result"]["checkpoint"].as_str().unwrap().contains("checkpoint"),
        "{rip}"
    );
    let applied = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": id, "plan_id": rip["result"]["plan_id"], "confirm": true,
                    "idempotency_key": key("rip"), "checkpoint": "before the rip-up" }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["checkpoint"]["unsaved_included"], false, "{applied}");
    assert_eq!(
        mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["track_count"],
        0
    );

    // The diff sees the unsaved rip-up (the file on disk still has the tracks); `latest` is the
    // one the apply took, with the tracks in it.
    let latest = mcp
        .call("checkpoint_diff", json!({ "session_id": id, "checkpoint": "latest" }))
        .await;
    assert_eq!(latest["result"]["identical"], false, "{latest}");
    println!("DIFF {}", latest["result"]["differences"]);
    let diff = mcp
        .call("checkpoint_diff", json!({ "session_id": id, "checkpoint": first_id }))
        .await;
    assert_eq!(diff["result"]["identical"], false, "{diff}");
    let board_lines = diff["result"]["differences"]["board"].to_string();
    assert!(board_lines.contains("tracks removed"), "{diff}");
    assert!(
        diff["result"]["differences"]["nets"]
            .to_string()
            .contains("track(s), was"),
        "{diff}"
    );

    // Restore refuses over the unsaved rip-up, and for a ghost id or without confirm.
    let refused = mcp
        .call(
            "checkpoint_restore",
            json!({ "session_id": id, "checkpoint": first_id, "confirm": true }),
        )
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]["message"].as_str().unwrap().contains("unsaved"),
        "{refused}"
    );
    let unconfirmed = mcp
        .call(
            "checkpoint_restore",
            json!({ "session_id": id, "checkpoint": first_id, "confirm": false }),
        )
        .await;
    assert_eq!(unconfirmed["ok"], false, "{unconfirmed}");
    // Saved, then restored: the tracks are back, the session is reloaded, and the state before
    // the restore is itself a checkpoint.
    assert_eq!(mcp.call("pcb_save", json!({ "session_id": id })).await["ok"], true);
    let ghost = mcp
        .call(
            "checkpoint_restore",
            json!({ "session_id": id, "checkpoint": "nope", "confirm": true }),
        )
        .await;
    assert_eq!(ghost["ok"], false, "{ghost}");
    let restored = mcp
        .call(
            "checkpoint_restore",
            json!({ "session_id": id, "checkpoint": first_id, "confirm": true }),
        )
        .await;
    assert_eq!(restored["ok"], true, "{restored}");
    assert!(
        restored["result"]["files_written"].to_string().contains("kicad_pcb"),
        "{restored}"
    );
    assert_eq!(restored["result"]["sessions_reloaded"], json!([id]), "{restored}");
    let before_id = restored["result"]["checkpoint_of_the_state_before"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["track_count"],
        tracks_before,
        "the tracks are back in the open session"
    );
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(info["result"]["status"]["unsaved_changes"], false, "{info}");
    let rules = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    assert!(
        rules["result"]["net_classes"].to_string().contains("Power"),
        "the rules are the checkpoint's: {rules}"
    );

    // And the restore can be undone.
    let listing = mcp.call("checkpoint_list", json!({ "session_id": id })).await;
    assert_eq!(listing["result"]["count"], 3, "{listing}");
    let undo = mcp
        .call(
            "checkpoint_restore",
            json!({ "session_id": id, "checkpoint": before_id, "confirm": true }),
        )
        .await;
    assert_eq!(undo["ok"], true, "{undo}");
    assert_eq!(
        mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["track_count"],
        0,
        "the rip-up is back"
    );

    // An editor that has the files open blocks a restore; with a project path and no session.
    mcp.call("pcb_close", json!({ "session_id": id })).await;
    let lock = std::path::Path::new(&pcb).with_file_name(format!(
        "~{}.lck",
        std::path::Path::new(&pcb).file_name().unwrap().to_string_lossy()
    ));
    std::fs::write(&lock, "{}").unwrap();
    let blocked = mcp
        .call(
            "checkpoint_restore",
            json!({ "project_path": pcb, "checkpoint": first_id, "confirm": true }),
        )
        .await;
    assert_eq!(blocked["error"]["code"], "DOCUMENT_OPEN_ELSEWHERE", "{blocked}");
    std::fs::remove_file(&lock).unwrap();
    let by_path = mcp
        .call(
            "checkpoint_diff",
            json!({ "project_path": pcb, "checkpoint": first_id, "against": before_id }),
        )
        .await;
    assert_eq!(by_path["ok"], true, "{by_path}");
    assert_eq!(by_path["result"]["identical"], false, "{by_path}");
}

/// Phase 14.7: symbols are found and described without placing them.
#[tokio::test]
async fn live_symbols_are_searched_and_described() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let mut mcp = Mcp::start().await;
    let started = std::time::Instant::now();
    let found = mcp.call("sym_search", json!({ "query": "ams1117 3.3" })).await;
    println!(
        "SYM SEARCH (cold) {:?}: {}",
        started.elapsed(),
        found["result"]["symbols"][0]
    );
    assert_eq!(found["ok"], true, "{found}");
    let first = &found["result"]["symbols"][0];
    assert_eq!(first["id"], "Regulator_Linear:AMS1117-3.3", "{found}");
    assert_eq!(first["pins"], 3, "{found}");
    assert!(first["footprint"].as_str().unwrap().contains("SOT-223"), "{found}");
    assert!(first["footprint_filters"].as_str().unwrap().contains("SOT"), "{found}");
    // By description and keyword, and narrowed to a library.
    let ldo = mcp
        .call(
            "sym_search",
            json!({ "query": "ldo fixed positive", "library": "Regulator_Linear", "limit": 5 }),
        )
        .await;
    assert!(ldo["result"]["count"].as_u64().unwrap() >= 3, "{ldo}");
    assert!(
        ldo["result"]["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["id"].as_str().unwrap().starts_with("Regulator_Linear:")),
        "{ldo}"
    );
    let again = std::time::Instant::now();
    let _ = mcp.call("sym_search", json!({ "query": "usb c receptacle" })).await;
    println!("SYM SEARCH (warm) {:?}", again.elapsed());
    let power = mcp
        .call("sym_search", json!({ "query": "pwr_flag", "library": "power" }))
        .await;
    assert_eq!(power["result"]["symbols"][0]["power"], true, "{power}");
    let none = mcp.call("sym_search", json!({ "query": "zzzzqqqq" })).await;
    assert_eq!(none["result"]["count"], 0, "{none}");

    // One symbol with its pins: a derived symbol has its parent's.
    let ams = mcp
        .call("sym_get", json!({ "id": "Regulator_Linear:AMS1117-3.3" }))
        .await;
    assert_eq!(ams["ok"], true, "{ams}");
    assert_eq!(ams["result"]["pin_count"], 3, "{ams}");
    assert_eq!(ams["result"]["reference_prefix"], "U", "{ams}");
    let names: Vec<&str> = ams["result"]["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"VI") && names.contains(&"VO") && names.contains(&"GND"),
        "{ams}"
    );
    assert!(ams["result"]["pins"][0]["electrical_type"].is_string());
    let r = mcp.call("sym_get", json!({ "id": "Device:R" })).await;
    assert_eq!(r["result"]["pin_count"], 2, "{r}");
    assert_eq!(r["result"]["units"], 1);
    let missing = mcp.call("sym_get", json!({ "id": "Device:NoSuchPart" })).await;
    assert_eq!(missing["ok"], false, "{missing}");
    let bad = mcp.call("sym_get", json!({ "id": "R" })).await;
    assert_eq!(bad["ok"], false, "{bad}");
}

/// Phase 14.7: a circuit with a pin left open and a power flag on a supply net; the no-connect flag
/// and the flag part are drawn, read back, and ERC has nothing to say about the open pin.
#[tokio::test]
async fn live_circuit_no_connects_and_power_flags_through_the_file_provider() {
    circuit_flags_flow("file").await;
}

#[tokio::test]
async fn live_circuit_no_connects_and_power_flags_through_the_api() {
    circuit_flags_flow("headless").await;
}

async fn circuit_flags_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-ncflags-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("flags.kicad_sch");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "create": true, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let circuit = json!({ "schema_version": 1, "name": "flags",
        "components": [
            { "id": "r1", "library_id": "Device:R", "value": "1k", "reference_preference": "R1" },
            { "id": "r2", "library_id": "Device:R", "value": "2k", "reference_preference": "R2" } ],
        "nets": [
            { "name": "+5V", "pins": [ { "component_id": "r1", "pin_number": "1" } ] },
            { "name": "MID", "pins": [ { "component_id": "r1", "pin_number": "2" }, { "component_id": "r2", "pin_number": "1" } ] },
            { "name": "GND", "pins": [ { "component_id": "r2", "pin_number": "2" } ] } ],
        "power_flags": [ "+5V", "GND" ] });
    let with_open_pin = |mut c: Value| {
        // R2's pin 2 is left open instead of on GND.
        c["nets"][2]["pins"] = json!([]);
        c["nets"].as_array_mut().unwrap().pop();
        c["no_connects"] = json!([{ "component_id": "r2", "pin_number": "2" }]);
        c["power_flags"] = json!(["+5V"]);
        c
    };
    // Mistakes are refused with the reason.
    let mut bad = with_open_pin(circuit.clone());
    bad["no_connects"] = json!([{ "component_id": "r1", "pin_number": "1" }]);
    let refused = mcp
        .call("sch_plan_changes", json!({ "session_id": id, "circuit": bad }))
        .await;
    assert!(refused.to_string().contains("NO_CONNECT_PIN_IN_NET"), "{refused}");
    let mut ghost = circuit.clone();
    ghost["power_flags"] = json!(["+9V"]);
    let refused = mcp
        .call("sch_plan_changes", json!({ "session_id": id, "circuit": ghost }))
        .await;
    assert!(refused.to_string().contains("POWER_FLAG_UNKNOWN_NET"), "{refused}");

    let plan = mcp
        .call(
            "sch_plan_changes",
            json!({ "session_id": id, "circuit": with_open_pin(circuit) }),
        )
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    assert_eq!(plan["result"]["counts"]["no_connects"], 1, "{plan}");
    assert!(plan.to_string().contains("add_no_connect"), "{plan}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("ncflags-{provider}-{}", std::process::id()) }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let symbols = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    assert!(
        symbols.to_string().contains("PWR_FLAG"),
        "the flag is a part: {symbols}"
    );
    let text = std::fs::read_to_string(&schematic).unwrap();
    assert_eq!(
        text.matches("(no_connect").count(),
        1,
        "one no-connect flag in the file"
    );
    // ERC: the open pin is marked, so it is not reported as unconnected.
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    // The open pin is marked, and the flag is joined to its net (a junction where the flag sits
    // on the wire: without it KiCad 10 reads the flag as unconnected and the supply as undriven).
    println!("ERC ({provider}) {}", erc["result"]["violations"]);
    assert_eq!(erc["ok"], true, "{erc}");
    assert_eq!(erc["result"]["violations"], json!([]), "a clean sheet: {erc}");
    mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 14.7: a pin moves to another net and two pins swap nets on a drawn sheet, changing only
/// those pins' wiring, and the nets are read back from KiCad.
#[tokio::test]
async fn live_pins_change_nets_through_the_file_provider() {
    pin_net_flow("file").await;
}

#[tokio::test]
async fn live_pins_change_nets_through_the_api() {
    pin_net_flow("headless").await;
}

async fn pin_net_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-pinnet-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("regulator.kicad_sch");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "create": true, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let key = |n: &str| format!("pinnet-{provider}-{n}-{}", std::process::id());
    let circuit: Value = serde_json::from_str(include_str!("../../../docs/examples/regulator-3v3.json")).unwrap();
    let plan = mcp
        .call("sch_plan_changes", json!({ "session_id": id, "circuit": circuit }))
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": key("build") }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    // Changes that remove drawing items need a saved document (so a failed one can be reverted).
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let net_of = |nets: &Value, pin: &str| -> String {
        let (reference, number) = pin.split_once('.').unwrap();
        nets["result"]["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| {
                n["pins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["reference"] == reference && p["pin"] == number)
            })
            .map(|n| n["name"].as_str().unwrap().to_owned())
            .unwrap_or_default()
    };
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert!(net_of(&nets, "C5.1").contains("3V3"), "{nets}");
    let wires_before = std::fs::read_to_string(&schematic)
        .map(|t| t.matches("(wire").count())
        .unwrap_or(0);

    // Refusals.
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "move": { "pin": "C5.1", "to_net": "+3V3" } }),
        json!({ "session_id": id, "move": { "pin": "C9.1", "to_net": "GND" } }),
        json!({ "session_id": id, "move": { "pin": "C5.9", "to_net": "GND" } }),
        json!({ "session_id": id, "swap": ["C3.1", "C4.1"] }),
        json!({ "session_id": id, "swap": ["C3.1"] }),
    ] {
        let r = mcp.call("sch_pin_net_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    // C5.1 moves from +3V3 to +5V.
    let moved = mcp
        .call(
            "sch_pin_net_plan",
            json!({ "session_id": id, "move": { "pin": "C5.1", "to_net": "+5V" } }),
        )
        .await;
    assert_eq!(moved["ok"], true, "{moved}");
    let (removals, ops) = (
        moved["result"]["removals"].as_array().map_or(0, Vec::len),
        moved["result"]["operations"].as_array().map_or(0, Vec::len),
    );
    println!("PIN MOVE ({provider}): {removals} removals, {ops} additions");
    assert!(removals + ops <= 8, "only that pin's drawing changes: {moved}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": moved["result"]["plan_id"], "confirm": true, "idempotency_key": key("move") }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(
        applied["result"]["verified"], true,
        "KiCad reads the nets as planned: {applied}"
    );
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert!(net_of(&nets, "C5.1").contains("5V"), "{nets}");
    assert!(
        net_of(&nets, "C3.1").contains("3V3"),
        "the rest of +3V3 is as it was: {nets}"
    );

    // Two pins swap: C5.1 (now +5V) and C3.1 (+3V3).
    let swapped = mcp
        .call(
            "sch_pin_net_plan",
            json!({ "session_id": id, "swap": ["C5.1", "C3.1"] }),
        )
        .await;
    assert_eq!(swapped["ok"], true, "{swapped}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": swapped["result"]["plan_id"], "confirm": true, "idempotency_key": key("swap") }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert!(net_of(&nets, "C5.1").contains("3V3"), "{nets}");
    assert!(net_of(&nets, "C3.1").contains("5V"), "{nets}");
    if provider == "file" {
        let wires_after = std::fs::read_to_string(&schematic).unwrap().matches("(wire").count();
        println!("WIRES {wires_before} -> {wires_after}");
        assert!(
            wires_after.abs_diff(wires_before) <= 6,
            "the sheet was not redrawn: {wires_before} -> {wires_after}"
        );
    }
    mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 14.8: the autorouter is told which nets to route and what it may rip up; tracks already on
/// the board stay (a locked one stays locked and is not doubled); a net class gives a net its width.
/// Needs Freerouting.
#[tokio::test]
async fn live_board_autoroute_is_controlled() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") || !freerouting_configured() {
        eprintln!("skipped: set KICAD_LIVE=1 and set up Freerouting");
        return;
    }
    let pcb = board_fixture("autoctl", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-autoctl-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );
    // One track by hand, locked: it must stay, and stay locked, and not be drawn twice.
    let route = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [{ "points": [{ "pad": "J1.1" }, { "pad": "F1.1" }], "locked": true }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &route, &key("route")).await["result"]["verified"],
        true
    );
    let tracks_of = |list: &Value| -> Vec<Value> { list["result"]["tracks"].as_array().unwrap().clone() };
    let nets_with_tracks = |tracks: &[Value]| -> std::collections::BTreeSet<String> {
        tracks.iter().map(|t| t["net"].as_str().unwrap().to_owned()).collect()
    };
    let list = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let hand = tracks_of(&list);
    assert_eq!(hand.len(), 1, "{list}");
    assert_eq!(hand[0]["locked"], true);

    // Refusals.
    for bad in [
        json!({ "session_id": id, "nets": ["NOPE"] }),
        json!({ "session_id": id, "exclude_nets": ["NOPE"] }),
        json!({ "session_id": id, "nets": ["GND"], "exclude_nets": ["GND"] }),
    ] {
        let r = mcp.call("pcb_autoroute_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    // 1. Only +3V3.
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "nets": ["+3V3"], "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["routes"]["nets"], json!(["+3V3"]), "{plan}");
    assert!(
        plan["result"]["routes"]["left_alone"].to_string().contains("GND"),
        "{plan}"
    );
    assert_eq!(plan["result"]["routes"]["keep_existing"], true);
    assert_eq!(
        plan["result"]["replaces"]["tracks"], 0,
        "the hand track is written again as it is: {plan}"
    );
    assert_eq!(plan["result"]["replaces"]["locked_tracks_kept"], 1, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("only-3v3")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after = tracks_of(&mcp.call("pcb_list_tracks", json!({ "session_id": id })).await);
    let nets = nets_with_tracks(&after);
    println!("ONLY +3V3: tracks on {nets:?}");
    assert_eq!(
        nets,
        ["+3V3".to_owned(), "/VBUS".to_owned()].into(),
        "only the asked net and the hand track"
    );
    // The locked hand track is still there, still locked, and there is one of it.
    let vbus: Vec<&Value> = after.iter().filter(|t| t["net"] == "/VBUS").collect();
    assert_eq!(vbus.len(), 1, "not doubled: {after:?}");
    assert_eq!(vbus[0]["locked"], true);
    let tracks_3v3 = after.iter().filter(|t| t["net"] == "+3V3").count();

    // 2. Everything but GND: the +3V3 tracks are kept, GND stays bare.
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "exclude_nets": ["GND"], "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert!(!plan["result"]["routes"]["nets"].to_string().contains("GND"), "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("not-gnd")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after = tracks_of(&mcp.call("pcb_list_tracks", json!({ "session_id": id })).await);
    assert!(!nets_with_tracks(&after).contains("GND"), "GND was left alone");
    assert_eq!(
        after.iter().filter(|t| t["net"] == "+3V3").count(),
        tracks_3v3,
        "the +3V3 tracks were kept"
    );
    assert!(
        applied["result"]["drc"]["unrouted_after"].as_u64().unwrap() > 0,
        "GND is not connected: {applied}"
    );

    // 3. Ripping up +3V3 and routing it again: the plan says what it rips up.
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "nets": ["+3V3"], "keep_existing": false, "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["routes"]["keep_existing"], false);
    assert_eq!(plan["result"]["routes"]["ripped_up"]["tracks"], tracks_3v3, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("rip-3v3")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after = tracks_of(&mcp.call("pcb_list_tracks", json!({ "session_id": id })).await);
    assert!(nets_with_tracks(&after).contains("+3V3"));
    assert_eq!(
        after
            .iter()
            .filter(|t| t["net"] == "/VBUS" && t["locked"] == true)
            .count(),
        1,
        "the locked track stayed"
    );

    // 4. A net class gives GND its width, and the router uses it.
    let rules = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id, "net_classes": [{ "name": "Power", "track_width_mm": 0.5 }],
                    "assign": [{ "net": "GND", "class": "Power" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &rules, &key("rules")).await["result"]["verified"],
        true
    );
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "nets": ["GND"], "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let gnd = plan["result"]["session"]["nets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["net"] == "GND")
        .expect("GND in the session")
        .clone();
    println!("GND in the session: {gnd}");
    assert!(
        gnd["min_width_mm"].as_f64().unwrap() >= 0.5 - 1e-6,
        "every GND track is as wide as its net class says: {gnd}"
    );
    let applied = apply_board(&mut mcp, &id, &plan, &key("gnd")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // 5. One rectangle (Phase 28): nothing to do while all is connected; then +3V3 loses its tracks
    // in half of the board and is routed there again, with everything outside the very same item.
    let area = json!({ "min": { "x_mm": 100, "y_mm": 80 }, "max": { "x_mm": 136, "y_mm": 108 } });
    for (bad, says) in [
        (json!({ "session_id": id, "area": area }), "connected already"),
        (
            json!({ "session_id": id, "area": area, "keep_existing": false }),
            "keep_existing",
        ),
    ] {
        let r = mcp.call("pcb_autoroute_plan", bad).await;
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["error"]["message"].as_str().unwrap().contains(says), "{r}");
    }
    let cut = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "delete", "select": { "nets": ["+3V3"] } }),
        )
        .await;
    let cut = apply_board(&mut mcp, &id, &cut, &key("cut")).await;
    assert_eq!(cut["ok"], true, "{cut}");
    let was = tracks_of(&mcp.call("pcb_list_tracks", json!({ "session_id": id })).await);
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "area": area, "exclude_nets": ["GND"], "time_limit_s": 60 }),
        )
        .await;
    println!("AREA {}", plan["result"]["area"]);
    assert_eq!(plan["ok"], true, "{plan}");
    let open = &plan["result"]["area"]["open_connections"];
    assert!(open["after"].as_u64() < open["before"].as_u64(), "{open}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("area")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["kind"], "autoroute_area");
    let now = tracks_of(&mcp.call("pcb_list_tracks", json!({ "session_id": id })).await);
    assert!(nets_with_tracks(&now).contains("+3V3"));
    for t in was.iter().filter(|t| t["net"] == "GND" || t["locked"] == true) {
        assert!(now.contains(t), "the same item as before: {t}");
    }
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Against a real KiCad 11 PCB editor: the board routed by Freerouting, after a plan that shows
/// the router's result. Open a **copy** of a placed board in the PCB Editor, press "KiCad AI:
/// connect" there, then run with THINGSVU_GUI_PCB_AUTOROUTE=1 and THINGSVU_FREEROUTING.
#[tokio::test]
async fn gui_pcb_autoroute_demo() {
    if std::env::var("THINGSVU_GUI_PCB_AUTOROUTE").as_deref() != Ok("1") {
        eprintln!(
            "skipped: set THINGSVU_GUI_PCB_AUTOROUTE=1 and THINGSVU_FREEROUTING with a registered KiCad PCB editor"
        );
        return;
    }
    let mut mcp = Mcp::start().await;
    let opened = mcp.call("pcb_open", json!({ "provider": "gui" })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let plan = mcp.call("pcb_autoroute_plan", json!({ "session_id": id })).await;
    println!(
        "GUI AUTOROUTE PLAN router {} session {} replaces {} warnings {}",
        plan["result"]["router"]["unrouted"],
        plan["result"]["session"]["segments"],
        plan["result"]["replaces"],
        plan["result"]["warnings"]
    );
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(
        &mut mcp,
        &id,
        &plan,
        &format!("gui-pcb-autoroute-{}", std::process::id()),
    )
    .await;
    println!(
        "GUI AUTOROUTE APPLY verified {} unrouted {} -> {}, errors {} -> {}, problems {}",
        applied["result"]["verified"],
        applied["result"]["drc"]["unrouted_before"],
        applied["result"]["drc"]["unrouted_after"],
        applied["result"]["drc"]["errors_before"],
        applied["result"]["drc"]["errors_after"],
        applied["result"]["problems"]
    );
    let closed = mcp.call("pcb_close", json!({ "session_id": id })).await;
    assert_eq!(closed["ok"], true, "{closed}");
    println!("GUI DONE: the board is routed; Ctrl+Z undoes KiCad's import");
}

/// A change that makes DRC worse is rolled back, and the board read again is as it was; with
/// keep_if_unverified it stays. Also: a track that would pass inside the board's hole clearance is
/// refused at plan time.
#[tokio::test]
async fn live_board_change_that_fails_drc_is_rolled_back() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("rollback", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-rollback-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    // An outline fitted around the parts, with a hole beside them.
    let fitted = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "margin_mm": 8, "hole_positions": [{ "x_mm": -4.5, "y_mm": 7 }] }),
        )
        .await;
    assert_eq!(fitted["ok"], true, "{fitted}");
    let applied = apply_board(&mut mcp, &id, &fitted, &key("fitted")).await;
    assert_eq!(applied["result"]["verified"], true, "{}", applied["result"]["problems"]);

    // 0.21 mm from the hole's edge: clear of the 0.2 mm net class, inside the 0.25 mm hole clearance.
    let list = mcp
        .call("pcb_list_footprints", json!({ "session_id": id, "include_pads": true }))
        .await;
    let edge = footprint(&list, "H1")["pads"][0]["copper"]["max"]["y"]
        .as_f64()
        .unwrap();
    let y = ((edge + 0.21 + 0.1) * 1000.0).round() / 1000.0;
    let near_hole = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [{ "net": "GND", "points": [{ "x_mm": -6.5, "y_mm": y, "layer": "B.Cu" }, { "x_mm": -2.5, "y_mm": y }] }] }),
        )
        .await;
    assert_eq!(near_hole["ok"], false, "{near_hole}");
    assert!(
        near_hole["error"]["message"].as_str().unwrap().contains("H1 (hole)"),
        "{near_hole}"
    );

    // An outline far too small: its plan warns, DRC after it is worse, so it is rolled back.
    let before = mcp.call("pcb_info", json!({ "session_id": id })).await["result"]["outline"].clone();
    let small = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "replace": true, "width_mm": 8, "height_mm": 6 }),
        )
        .await;
    assert_eq!(small["ok"], true, "{small}");
    assert!(
        small["result"]["warnings"]
            .to_string()
            .contains("outside the new outline"),
        "{small}"
    );
    let applied = apply_board(&mut mcp, &id, &small, &key("small")).await;
    println!("ROLLBACK {} {}", applied["result_state"], applied["result"]["rollback"]);
    println!("ROLLBACK PROBLEMS {}", applied["result"]["problems"]);
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result_state"], "rejected", "{applied}");
    assert!(applied["result"]["problems"].to_string().contains("DRC:"), "{applied}");
    assert_eq!(applied["result"]["rollback"]["restored"], true, "{applied}");
    assert_eq!(
        applied["result"]["rollback"]["restore"]["recreated"], 1,
        "the old outline: {applied}"
    );
    assert_eq!(applied["result"]["applied"], false, "{applied}");
    let after = mcp.call("pcb_info", json!({ "session_id": id })).await["result"]["outline"].clone();
    assert_eq!(after, before, "the fitted outline is back");

    // Kept on request.
    let small = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "replace": true, "width_mm": 8, "height_mm": 6 }),
        )
        .await;
    let kept = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": id, "plan_id": small["result"]["plan_id"], "confirm": true,
                    "idempotency_key": key("keep"), "keep_if_unverified": true }),
        )
        .await;
    assert_eq!(kept["result_state"], "partial", "{kept}");
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert!(
        (info["result"]["outline"]["width"].as_f64().unwrap() - 8.05).abs() < 0.02,
        "{info}"
    );
}

/// Whether an autorouter is set up for the server (an environment variable or the installer's
/// settings file).
fn freerouting_configured() -> bool {
    std::env::var_os("THINGSVU_FREEROUTING").is_some()
        || std::env::var_os("THINGSVU_CONFIG").is_some()
        || kicad_session::registry::config_file().is_file()
}

/// Phase 14.1: the `fields` of a planned part are written to the placed symbol (hidden) and read
/// back; a field that cannot be written is refused, never dropped. Both providers.
#[tokio::test]
async fn live_circuit_plan_fields_are_written_through_the_file_provider() {
    plan_fields_flow("file").await;
}

#[tokio::test]
async fn live_circuit_plan_fields_are_written_through_the_api() {
    plan_fields_flow("headless").await;
}

async fn plan_fields_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-fields-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("fields.kicad_sch");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "create": true, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let circuit = |fields: Value| {
        json!({ "schema_version": 1, "name": "fields",
            "components": [
                { "id": "r1", "library_id": "Device:R", "value": "10k", "reference_preference": "R1", "fields": fields },
                { "id": "r2", "library_id": "Device:R", "value": "4k7", "reference_preference": "R2" } ],
            "nets": [ { "name": "MID", "pins": [
                { "component_id": "r1", "pin_number": "2" }, { "component_id": "r2", "pin_number": "1" } ] } ] })
    };
    // A field that cannot be written is refused.
    for name in ["Reference", "Value", "DNP"] {
        let refused = mcp
            .call(
                "sch_plan_changes",
                json!({ "session_id": id, "circuit": circuit(json!({ name: "x" })) }),
            )
            .await;
        assert_eq!(refused["result"]["can_apply"], false, "{name}: {refused}");
        assert!(refused.to_string().contains("UNWRITABLE_FIELD"), "{name}: {refused}");
    }
    let plan = mcp
        .call(
            "sch_plan_changes",
            json!({ "session_id": id, "circuit": circuit(json!({ "MPN": "RC0603FR-0710KL", "Manufacturer": "Yageo" })) }),
        )
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    assert!(
        plan.to_string().contains("RC0603FR-0710KL"),
        "the plan shows the field: {plan}"
    );
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("fields-{provider}-{}", std::process::id()) }),
        )
        .await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await;
    let custom = bom["result"]["custom_fields"].to_string();
    assert!(custom.contains("MPN") && custom.contains("Manufacturer"), "{bom}");
    assert!(bom.to_string().contains("RC0603FR-0710KL"), "{bom}");
    mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Holes made by v0.7.0 had no attributes: the review and the export checks warn, and
/// `pcb_footprint_attrs_plan` repairs them, read back from the board.
#[tokio::test]
async fn live_board_old_holes_are_repaired() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("holes", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-holes-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 44, "height_mm": 34, "origin": { "x_mm": 100, "y_mm": 80 },
                    "mounting_holes": "corners", "hole_inset_mm": 3.5 }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    // The outline is a drawing on Edge.Cuts: a rectangle 44 x 34 mm at the origin asked for.
    let drawings = mcp
        .call(
            "pcb_list_drawings",
            json!({ "session_id": id, "layers": ["Edge.Cuts"], "kinds": ["rect"] }),
        )
        .await;
    assert_eq!(drawings["result"]["shapes_matching"], 1, "{drawings}");
    let edge = &drawings["result"]["shapes"][0];
    let (a, b) = (&edge["points"][0], &edge["points"][1]);
    let (w, h) = (
        (b["x"].as_f64().unwrap() - a["x"].as_f64().unwrap()).abs(),
        (b["y"].as_f64().unwrap() - a["y"].as_f64().unwrap()).abs(),
    );
    assert!((w - 44.0).abs() < 0.2 && (h - 34.0).abs() < 0.2, "{edge}");
    assert!(
        drawings["result"]["counts_by_layer"]["Edge.Cuts"].as_u64().unwrap() >= 1,
        "{drawings}"
    );
    let none = mcp
        .call(
            "pcb_list_drawings",
            json!({ "session_id": id, "layers": ["F.SilkS"], "kinds": ["text"] }),
        )
        .await;
    assert_eq!(none["result"]["texts_matching"], 0, "{none}");
    let codes = |review: &Value| -> Vec<String> {
        review["result"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["code"].as_str().unwrap().to_owned())
            .collect()
    };
    // New holes carry the attributes, so nothing is reported.
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    assert!(!codes(&review).contains(&"HOLE_LISTED_AS_PART".to_owned()), "{review}");

    // Unrouted connections come with the pointer to the autorouter.
    let drc = mcp.call("pcb_run_drc", json!({ "session_id": id })).await;
    assert!(drc["result"]["unrouted"].as_u64().unwrap() > 0, "{drc}");
    let hint = drc["result"]["hint"].as_str().unwrap();
    assert!(hint.contains("pcb_autoroute_plan"), "{drc}");
    // A summary has the counts and no list; types and a limit narrow the list (the counts stay).
    let summary = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "summary_only": true }))
        .await;
    assert!(summary["result"].get("violations").is_none(), "{summary}");
    assert_eq!(summary["result"]["unrouted"], drc["result"]["unrouted"], "{summary}");
    assert_eq!(summary["result"]["by_type"], drc["result"]["by_type"], "{summary}");
    let narrow = mcp
        .call(
            "pcb_run_drc",
            json!({ "session_id": id, "types": ["no_such_type"], "limit": 1, "refill_zones": false }),
        )
        .await;
    assert_eq!(narrow["result"]["violations"], json!([]), "{narrow}");
    assert_eq!(narrow["result"]["by_type"], drc["result"]["by_type"], "{narrow}");

    // Make them like v0.7.0 made them.
    let old: Vec<Value> = ["H1", "H2", "H3", "H4"]
        .iter()
        .map(|r| json!({ "reference": r, "exclude_from_bom": false, "exclude_from_pos": false, "board_only": false }))
        .collect();
    let undo = mcp
        .call(
            "pcb_footprint_attrs_plan",
            json!({ "session_id": id, "footprints": old }),
        )
        .await;
    assert_eq!(undo["result"]["kind"], "attributes", "{undo}");
    assert_eq!(
        apply_board(&mut mcp, &id, &undo, &key("old")).await["result"]["verified"],
        true
    );
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    assert!(codes(&review).contains(&"HOLE_LISTED_AS_PART".to_owned()), "{review}");
    let exported = mcp
        .call("pcb_export", json!({ "session_id": id, "outputs": ["positions"] }))
        .await;
    let checks = exported["result"]["checks"].as_array().unwrap();
    let holes = checks.iter().find(|c| c["id"] == "holes_marked").unwrap();
    assert_eq!(holes["status"], "warning", "{exported}");
    assert_eq!(holes["items"], json!(["H1", "H2", "H3", "H4"]));

    // The repair: every hole at once; a second plan has nothing to do.
    let fix = mcp
        .call(
            "pcb_footprint_attrs_plan",
            json!({ "session_id": id, "mounting_holes": true }),
        )
        .await;
    assert_eq!(fix["result"]["operations"].as_array().unwrap().len(), 4, "{fix}");
    let applied = apply_board(&mut mcp, &id, &fix, &key("fix")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(
        applied["result"]["report"]["attributes_set"].as_array().unwrap().len(),
        4
    );
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    assert!(!codes(&review).contains(&"HOLE_LISTED_AS_PART".to_owned()), "{review}");
    let again = mcp
        .call(
            "pcb_footprint_attrs_plan",
            json!({ "session_id": id, "mounting_holes": true }),
        )
        .await;
    assert_eq!(again["ok"], false, "{again}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// J1 with its pads and text in full.
async fn read_j1(mcp: &mut Mcp, id: &Value) -> Value {
    let list = mcp
        .call(
            "pcb_list_footprints",
            json!({ "session_id": id, "detail": "full", "include_pads": true, "references": ["J1"] }),
        )
        .await;
    footprint(&list, "J1").clone()
}

/// Phase 15.2: a placed footprint's pads and text are planned, applied, and read back; a change
/// that makes DRC worse is rolled back; a file session is refused.
#[tokio::test]
async fn live_footprint_pads_and_text_are_edited() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("fpedit", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-fpedit-{n}-{}", std::process::id());

    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let refused = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": file["result"]["session_id"],
                    "footprints": [{ "reference": "J1", "pads": [{ "number": "1", "zone_connection": "full" }] }] }),
        )
        .await;
    assert_eq!(refused["ok"], false, "a file session only reads: {refused}");
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;

    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let before = read_j1(&mut mcp, &id).await;
    let pad_before = before["detail"]["pads"][0].clone();
    assert_eq!(pad_before["zone_connection"], "inherited", "{pad_before}");

    // Refusals.
    for bad in [
        json!({ "session_id": id, "footprints": [] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J9", "pads": [{ "number": "1", "zone_connection": "full" }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "pads": [{ "number": "9", "zone_connection": "full" }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "pads": [{ "number": "1", "zone_connection": "often" }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "pads": [{ "number": "1", "drill_mm": 2.5 }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "pads": [{ "number": "1", "width_mm": 2.0 }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "pads": [{ "number": "1" }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "texts": [{ "field": "datasheet", "visible": false }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1", "texts": [{ "field": "value", "x_mm": 1 }] }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "J1" }] }),
    ] {
        let r = mcp.call("pcb_footprint_edit_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    // A bigger hole and pad, a zone connection, the reference moved to the fab layer, the value hidden.
    let plan = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{
                "reference": "J1",
                "pads": [{ "number": "1", "drill_mm": 1.1, "width_mm": 2.2, "height_mm": 2.2, "zone_connection": "full" }],
                "texts": [
                    { "field": "reference", "layer": "F.Fab", "height_mm": 0.8, "thickness_mm": 0.12, "dy_mm": -1.0 },
                    { "field": "value", "visible": false }
                ] }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["kind"], "footprint", "{plan}");
    assert_eq!(plan["result"]["operations"].as_array().unwrap().len(), 3, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("edit")).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(
        applied["result"]["report"]["pads_edited"],
        json!(["J1 pad 1"]),
        "{applied}"
    );
    let after = read_j1(&mut mcp, &id).await;
    let pad = &after["detail"]["pads"][0];
    println!("FPEDIT pad after {pad}");
    assert_eq!(pad["zone_connection"], "full", "{pad}");
    assert!((pad["drill"]["x"].as_f64().unwrap() - 1.1).abs() < 0.01, "{pad}");
    assert!((pad["size"]["x"].as_f64().unwrap() - 2.2).abs() < 0.01, "{pad}");
    // The other pads, their places and nets, are as they were.
    assert_eq!(
        after["detail"]["pads"][1]["drill"],
        before["detail"]["pads"][1]["drill"]
    );
    assert_eq!(pad["at"], pad_before["at"]);
    assert_eq!(pad["net"], pad_before["net"]);
    let text = |f: &Value, name: &str| {
        f["detail"]["texts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()
            .clone()
    };
    let reference = text(&after, "Reference");
    println!(
        "FPEDIT reference after {reference} (before {})",
        text(&before, "Reference")
    );
    assert_eq!(reference["layer"], "F.Fab", "{reference}");
    assert!(
        (reference["height"].as_f64().unwrap() - 0.8).abs() < 0.01,
        "{reference}"
    );
    let dy = reference["at"]["y"].as_f64().unwrap() - text(&before, "Reference")["at"]["y"].as_f64().unwrap();
    assert!((dy + 1.0).abs() < 0.01, "moved up by 1 mm: {dy}");
    assert_eq!(text(&after, "Value")["visible"], false);
    assert_eq!(text(&after, "Reference")["visible"], true);

    // The same again changes nothing.
    let again = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "J1",
                "pads": [{ "number": "1", "drill_mm": 1.1, "zone_connection": "full" }] }] }),
        )
        .await;
    assert_eq!(again["ok"], false, "{again}");

    // A turn of the reference text, read back.
    let turn = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "J1",
                "texts": [{ "field": "reference", "angle_deg": 90, "x_mm": 130, "y_mm": 100 }] }] }),
        )
        .await;
    assert_eq!(turn["ok"], true, "{turn}");
    let applied = apply_board(&mut mcp, &id, &turn, &key("turn")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // Copper so large that it breaks clearances: DRC is worse, the change is rolled back.
    let big = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "J1",
                "pads": [{ "number": "1", "width_mm": 9.0, "height_mm": 9.0, "drill_mm": 1.1 }] }] }),
        )
        .await;
    assert_eq!(big["ok"], true, "{big}");
    let applied = apply_board(&mut mcp, &id, &big, &key("big")).await;
    println!(
        "FPEDIT big pad: state {} problems {}",
        applied["result_state"], applied["result"]["problems"]
    );
    let now = read_j1(&mut mcp, &id).await;
    if applied["result"]["verified"] == false {
        assert_eq!(applied["result"]["rollback"]["restored"], true, "{applied}");
        assert!(
            (now["detail"]["pads"][0]["size"]["x"].as_f64().unwrap() - 2.2).abs() < 0.01,
            "the pad is back to 2.2 mm: {}",
            now["detail"]["pads"][0]
        );
        assert_eq!(now["detail"]["pads"][0]["zone_connection"], "full");
    }
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// One footprint with its pads in full.
async fn read_full(mcp: &mut Mcp, id: &Value, reference: &str) -> Value {
    let list = mcp
        .call(
            "pcb_list_footprints",
            json!({ "session_id": id, "detail": "full", "include_pads": true, "references": [reference] }),
        )
        .await;
    footprint(&list, reference).clone()
}

/// The pad numbered `number`, from `read_full`.
fn full_pad(f: &Value, number: &str) -> Value {
    f["detail"]["pads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["number"] == number)
        .cloned()
        .unwrap_or(Value::Null)
}

/// Phase 15.3: footprints replaced from the library. A footprint that matches is left alone; a
/// hand-edited pad is found by DRC and put back; another library footprint keeps the place and the
/// nets; a back-side footprint stays on the back; a pad on a net that the new footprint lacks is
/// refused; a file session is refused.
#[tokio::test]
async fn live_footprints_are_updated_from_the_library() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("fpupdate", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-fpupdate-{n}-{}", std::process::id());

    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let refused = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": file["result"]["session_id"], "footprints": [{ "reference": "R3" }] }),
        )
        .await;
    assert_eq!(refused["ok"], false, "a file session only reads: {refused}");
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;

    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let before = read_full(&mut mcp, &id, "R3").await;
    println!("FPUPDATE R3 before {before}");
    let net1 = full_pad(&before, "1")["net"].clone();
    let net2 = full_pad(&before, "2")["net"].clone();
    assert_ne!(net1, "", "R3 pad 1 is on a net");

    // Nothing differs yet: a named footprint and mismatched: true are both refused.
    let same = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "R3" }] }),
        )
        .await;
    assert_eq!(same["ok"], false, "{same}");
    assert!(
        same["error"]["message"].as_str().unwrap().contains("already matches"),
        "{same}"
    );
    let none = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "mismatched": true }),
        )
        .await;
    assert_eq!(none["ok"], false, "{none}");
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "footprints": [{ "reference": "R9" }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "R3", "footprint": "R_0805" }] }),
        json!({ "session_id": id, "footprints": [{ "reference": "R3", "footprint": "Resistor_SMD:No_Such" }] }),
    ] {
        let r = mcp.call("pcb_footprint_update_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    // J1 as a one-pin header would drop pad 2 and its net.
    let lost = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "J1",
                "footprint": "Connector_PinHeader_2.54mm:PinHeader_1x01_P2.54mm_Vertical" }] }),
        )
        .await;
    assert_eq!(lost["ok"], false, "{lost}");
    assert!(
        lost["error"]["message"].as_str().unwrap().contains("no pad 2"),
        "{lost}"
    );
    let allowed = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "allow_removed_pads": true, "footprints": [{ "reference": "J1",
                "footprint": "Connector_PinHeader_2.54mm:PinHeader_1x01_P2.54mm_Vertical" }] }),
        )
        .await;
    assert_eq!(allowed["ok"], true, "{allowed}");

    // A hand edit makes R3 differ from the library; DRC finds it and the update puts it back.
    let edit = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "R3",
                "pads": [{ "number": "1", "width_mm": 1.0, "height_mm": 0.95 }] }] }),
        )
        .await;
    assert_eq!(edit["ok"], true, "{edit}");
    let applied = apply_board(&mut mcp, &id, &edit, &key("edit")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let plan = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "mismatched": true }),
        )
        .await;
    println!("FPUPDATE mismatched plan {plan}");
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["kind"], "footprint_update");
    assert_eq!(plan["result"]["library_check"]["ran"], true, "{plan}");
    let ops = plan["result"]["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 1, "{plan}");
    assert_eq!(ops[0]["reference"], "R3");
    assert_eq!(ops[0]["library_differs"], true);
    assert_eq!(ops[0]["pads"]["changed"][0]["number"], "1", "{plan}");
    assert_eq!(ops[0]["pads"]["unchanged"], json!(["2"]), "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("restore")).await;
    println!("FPUPDATE restore applied {applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["report"]["footprints_updated"], json!(["R3"]));
    let after = read_full(&mut mcp, &id, "R3").await;
    let pad1 = full_pad(&after, "1");
    assert!(
        (pad1["size"]["x"].as_f64().unwrap() - 0.8).abs() < 0.01,
        "back to the library's 0.8 mm: {pad1}"
    );
    assert_eq!(pad1["net"], net1);
    assert_eq!(full_pad(&after, "2")["net"], net2);
    assert_eq!(after["at"], before["at"]);
    assert_eq!(after["reference"], "R3");
    assert_eq!(after["value"], before["value"]);
    let none = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "mismatched": true }),
        )
        .await;
    assert_eq!(none["ok"], false, "nothing differs any more: {none}");
    // In the file: the mounting style (which the library's definition does not carry) and the
    // schematic pins' types are still there.
    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    let text = std::fs::read_to_string(&pcb).unwrap();
    let r3 = text
        .split("\n\t(footprint ")
        .find(|chunk| chunk.contains("(property \"Reference\" \"R3\""))
        .expect("R3 in the saved board");
    assert!(r3.contains("(attr smd)"), "R3 keeps its mounting style:\n{r3}");
    assert!(
        r3.contains("(pintype \"passive\")"),
        "R3's pads keep their pin types:\n{r3}"
    );

    // Another library footprint: the hand-solder 0603, nets and place kept.
    let hand = "Resistor_SMD:R_0603_1608Metric_Pad0.98x0.95mm_HandSolder";
    let plan = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "R3", "footprint": hand }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert!(
        plan["warnings"].to_string().contains("sch_footprint_plan"),
        "the schematic is named: {plan}"
    );
    let applied = apply_board(&mut mcp, &id, &plan, &key("hand")).await;
    println!("FPUPDATE hand applied {}", applied["result"]["problems"]);
    if applied["result"]["verified"] == true {
        let now = read_full(&mut mcp, &id, "R3").await;
        assert_eq!(now["library_id"], hand);
        assert!((full_pad(&now, "1")["size"]["x"].as_f64().unwrap() - 0.98).abs() < 0.01);
        assert_eq!(full_pad(&now, "1")["net"], net1);
        assert_eq!(full_pad(&now, "2")["net"], net2);
        assert_eq!(now["at"], before["at"]);
    } else {
        // Larger pads can break a clearance on this tight board; then the change is rolled back.
        assert_eq!(applied["result"]["rollback"]["restored"], true, "{applied}");
        let now = read_full(&mut mcp, &id, "R3").await;
        assert_eq!(now["library_id"], "Resistor_SMD:R_0603_1608Metric");
    }

    // On the back: R3 flipped, then given the plain 0603 again; it stays on the back.
    let flip = mcp
        .call(
            "pcb_move_plan",
            json!({ "session_id": id, "moves": [{ "reference": "R3", "side": "back" }] }),
        )
        .await;
    assert_eq!(flip["ok"], true, "{flip}");
    let flipped = apply_board(&mut mcp, &id, &flip, &key("flip")).await;
    assert_eq!(flipped["ok"], true, "{flipped}");
    let on_back = read_full(&mut mcp, &id, "R3").await;
    assert_eq!(on_back["side"], "back", "{on_back}");
    let plan = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "R3",
                "footprint": "Resistor_SMD:R_0603_1608Metric" }] }),
        )
        .await;
    if plan["ok"] == true {
        assert_eq!(plan["result"]["operations"][0]["side"], "back", "{plan}");
        let applied = apply_board(&mut mcp, &id, &plan, &key("back")).await;
        println!("FPUPDATE back applied {}", applied["result"]["problems"]);
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let now = read_full(&mut mcp, &id, "R3").await;
        assert_eq!(now["side"], "back", "{now}");
        assert_eq!(now["library_id"], "Resistor_SMD:R_0603_1608Metric");
        assert!(full_pad(&now, "1")["layers"].to_string().contains("B.Cu"), "{now}");
        assert_eq!(full_pad(&now, "1")["net"], net1);
        assert_eq!(now["at"], on_back["at"]);
    } else {
        // The hand-solder change was rolled back, so R3 already is the plain 0603.
        assert!(
            plan["error"]["message"].as_str().unwrap().contains("already matches"),
            "{plan}"
        );
    }

    // A 2512 in the 0603's place reaches its neighbours: DRC is worse and the change is rolled back
    // to the 0603 with its nets.
    let big = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "R3",
                "footprint": "Resistor_SMD:R_2512_6332Metric" }] }),
        )
        .await;
    assert_eq!(big["ok"], true, "{big}");
    let applied = apply_board(&mut mcp, &id, &big, &key("big")).await;
    println!(
        "FPUPDATE big: state {} problems {} rollback {}",
        applied["result_state"], applied["result"]["problems"], applied["result"]["rollback"]
    );
    if applied["result"]["verified"] == false {
        assert_eq!(applied["result"]["rollback"]["restored"], true, "{applied}");
        let now = read_full(&mut mcp, &id, "R3").await;
        assert_eq!(now["library_id"], "Resistor_SMD:R_0603_1608Metric", "{now}");
        assert_eq!(full_pad(&now, "1")["net"], net1);
        assert!((full_pad(&now, "1")["size"]["x"].as_f64().unwrap() - 0.8).abs() < 0.01);
    }
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 15.4: the silkscreen tidy moves references off pads, parts, and other text, measured as
/// KiCad draws them; board text is added on silkscreen (front and back) and removed; copper text
/// on a pad is refused; a file session is refused.
#[tokio::test]
async fn live_silkscreen_is_tidied_and_board_text_added() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("silk", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-silk-{n}-{}", std::process::id());

    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let refused = mcp
        .call(
            "pcb_silk_tidy_plan",
            json!({ "session_id": file["result"]["session_id"] }),
        )
        .await;
    assert_eq!(refused["ok"], false, "a file session only reads: {refused}");
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;

    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let drc_before = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "summary_only": true }))
        .await;
    let silk_count = |drc: &Value| {
        let t = &drc["result"]["by_type"];
        t["silk_overlap"].as_u64().unwrap_or(0) + t["silk_over_copper"].as_u64().unwrap_or(0)
    };
    println!("SILK DRC before {}", drc_before["result"]["by_type"]);

    // The tidy.
    let missing = mcp
        .call("pcb_silk_tidy_plan", json!({ "session_id": id, "references": ["Z9"] }))
        .await;
    assert_eq!(missing["ok"], false, "{missing}");
    let plan = mcp.call("pcb_silk_tidy_plan", json!({ "session_id": id })).await;
    println!(
        "SILK tidy plan: findings before {} moved {} unplaced {} after {}",
        plan["result"]["findings_before"],
        plan["result"]["moved"],
        plan["result"]["unplaced"],
        plan["result"]["findings_after"]
    );
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["kind"], "silk_tidy");
    let before_n = plan["result"]["findings_before"].as_array().unwrap().len();
    assert!(before_n > 0, "the fixture's references run into things: {plan}");
    assert!(!plan["result"]["moved"].as_array().unwrap().is_empty());
    let applied = apply_board(&mut mcp, &id, &plan, &key("tidy")).await;
    println!(
        "SILK tidy applied: verified {} problems {} silkscreen_after {}",
        applied["result"]["verified"], applied["result"]["problems"], applied["result"]["silkscreen_after"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let left = applied["result"]["silkscreen_after"]["problems"].as_u64().unwrap();
    assert!(
        (left as usize) < before_n,
        "fewer silkscreen problems: {left} after, {before_n} before"
    );
    let drc_after = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "summary_only": true }))
        .await;
    println!("SILK DRC after {}", drc_after["result"]["by_type"]);
    assert!(
        silk_count(&drc_after) < silk_count(&drc_before),
        "KiCad's DRC agrees: {} silkscreen warnings before, {} after",
        silk_count(&drc_before),
        silk_count(&drc_after)
    );

    // Board text: refusals first.
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "add": [{ "text": "", "x_mm": 8, "y_mm": 20 }] }),
        json!({ "session_id": id, "add": [{ "text": "X", "x_mm": 8, "y_mm": 20, "layer": "Edge.Cuts" }] }),
        json!({ "session_id": id, "add": [{ "text": "X", "x_mm": 8, "y_mm": 20, "knockout": true }] }),
        json!({ "session_id": id, "remove": ["no-such-id"] }),
    ] {
        let r = mcp.call("pcb_silk_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    // Copper text on J1's pad 1 is a short.
    let j1 = footprint(
        &mcp.call(
            "pcb_list_footprints",
            json!({ "session_id": id, "include_pads": true, "references": ["J1"] }),
        )
        .await,
        "J1",
    )
    .clone();
    let pad = &j1["pads"][0]["at"];
    let short = mcp
        .call(
            "pcb_silk_plan",
            json!({ "session_id": id, "add": [{ "text": "CU", "x_mm": pad["x"], "y_mm": pad["y"], "layer": "F.Cu" }] }),
        )
        .await;
    assert_eq!(short["ok"], false, "{short}");
    assert!(short["error"]["message"].as_str().unwrap().contains("short"), "{short}");

    // A version on the front, a revision on the back (mirrored), away from the parts.
    let plan = mcp
        .call(
            "pcb_silk_plan",
            json!({ "session_id": id, "add": [
                { "text": "V1.0", "x_mm": 8.0, "y_mm": 20.0 },
                { "text": "REV A", "x_mm": 8.0, "y_mm": 20.0, "layer": "B.SilkS", "height_mm": 1.2 }
            ] }),
        )
        .await;
    println!("SILK text plan {}", plan["result"]["operations"]);
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["kind"], "silk_text");
    assert_eq!(plan["result"]["operations"][1]["mirrored"], true, "{plan}");
    let ink = &plan["result"]["operations"][0]["ink"];
    assert!(
        ink["height"].as_f64().unwrap() > 1.0 && ink["height"].as_f64().unwrap() < 1.4,
        "1 mm text measures its ink (about 1.15 mm), not its box (1.7 mm): {ink}"
    );
    let applied = apply_board(&mut mcp, &id, &plan, &key("text")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["report"]["texts_added"], 2);
    let drawings = mcp
        .call("pcb_list_drawings", json!({ "session_id": id, "kinds": ["text"] }))
        .await;
    let texts = drawings["result"]["texts"].as_array().unwrap().clone();
    let v = texts
        .iter()
        .find(|t| t["text"] == "V1.0")
        .unwrap_or_else(|| panic!("V1.0 is on the board: {drawings}"));
    assert_eq!(v["layer"], "F.SilkS");
    let back = texts.iter().find(|t| t["text"] == "REV A").unwrap();
    assert_eq!(back["layer"], "B.SilkS");

    // And removed again.
    let plan = mcp
        .call("pcb_silk_plan", json!({ "session_id": id, "remove": [v["id"]] }))
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("remove")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let drawings = mcp
        .call("pcb_list_drawings", json!({ "session_id": id, "kinds": ["text"] }))
        .await;
    assert!(!drawings.to_string().contains("V1.0"), "{drawings}");
    assert!(drawings.to_string().contains("REV A"), "{drawings}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 15.5: a ground pour with a pad override and an islands setting, its pieces and islands
/// reported after the refill, and stitching vias in a grid and along the edge, clear of other
/// copper, DRC no worse.
#[tokio::test]
async fn live_board_is_poured_and_stitched() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("stitch", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-stitch-{n}-{}", std::process::id());
    let gnd_pockets = |r: &Value| {
        r["result"]["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["net"] == "GND")
            .map_or(1, |n| n["pockets"].as_array().unwrap().len())
    };

    // Unrouted, read from the file: every GND pad is a pocket of its own, and pours are not counted.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let conn = mcp
        .call(
            "pcb_connectivity",
            json!({ "session_id": file["result"]["session_id"], "nets": ["GND"] }),
        )
        .await;
    println!("STITCH connectivity from the file {}", conn["result"]["split_nets"]);
    assert_eq!(conn["ok"], true, "{conn}");
    assert!(gnd_pockets(&conn) >= 6, "{conn}");
    assert!(conn["result"]["pours"].as_str().unwrap().starts_with("not counted"));
    let bad = mcp
        .call(
            "pcb_connectivity",
            json!({ "session_id": file["result"]["session_id"], "nets": ["NOPE"] }),
        )
        .await;
    assert_eq!(bad["ok"], false, "{bad}");
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "corner_radius_mm": 1,
                    "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // Stitching before there is a pour is refused.
    let early = mcp.call("pcb_stitch_plan", json!({ "session_id": id })).await;
    assert_eq!(early["ok"], false, "{early}");
    assert!(early["error"]["message"].as_str().unwrap().contains("pour"), "{early}");

    // Refusals of the new zone arguments.
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "pad_connections": [{ "pad": "U1", "connection": "full" }] }),
        json!({ "session_id": id, "pad_connections": [{ "pad": "U1.2", "connection": "often" }] }),
        json!({ "session_id": id, "zones": [{ "net": "GND", "islands": "sometimes" }] }),
        json!({ "session_id": id, "zones": [{ "net": "GND", "islands": "keep", "islands_below_mm2": 1.0 }] }),
    ] {
        let r = mcp.call("pcb_zone_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    // GND on both layers, islands below 1 mm² removed, and U1's tab (pad 2, GND) flooded solid.
    let u1 = footprint(
        &mcp.call(
            "pcb_list_footprints",
            json!({ "session_id": id, "include_pads": true, "references": ["U1"] }),
        )
        .await,
        "U1",
    )
    .clone();
    let gnd_pad = u1["pads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["net"] == "GND")
        .expect("U1 has a GND pad")["number"]
        .as_str()
        .unwrap()
        .to_owned();
    let plan = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND", "islands": "below_area", "islands_below_mm2": 1.0 }],
                    "pad_connections": [{ "pad": format!("U1.{gnd_pad}"), "connection": "full" }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let ops = plan["result"]["operations"].as_array().unwrap();
    assert!(ops.iter().any(|o| o["op"] == "add_zone"), "{plan}");
    assert!(ops.iter().any(|o| o["op"] == "edit_pad"), "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("pour")).await;
    println!(
        "STITCH pour: verified {} problems {} fills {}",
        applied["result"]["verified"], applied["result"]["problems"], applied["result"]["fills"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let pours = applied["result"]["fills"]["pours"].as_array().unwrap();
    assert_eq!(pours.len(), 2, "one report per layer: {applied}");
    assert!(pours.iter().all(|p| p["pieces"].as_u64().unwrap() >= 1), "{applied}");
    let pads = mcp
        .call(
            "pcb_list_footprints",
            json!({ "session_id": id, "detail": "full", "references": ["U1"] }),
        )
        .await;
    let tab = footprint(&pads, "U1")["detail"]["pads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["number"] == gnd_pad.as_str())
        .unwrap()
        .clone();
    assert_eq!(tab["zone_connection"], "full", "{tab}");
    // The pours join every GND pad: the top one directly, the bottom one through J1's through-hole
    // pin (at the board edge, in a notch of the pour), so GND is one pocket and nothing is an island.
    let conn = mcp
        .call(
            "pcb_connectivity",
            json!({ "session_id": id, "nets": ["GND"], "all": true }),
        )
        .await;
    println!("STITCH connectivity after the pour {}", conn["result"]["nets"]);
    assert_eq!(gnd_pockets(&conn), 1, "{conn}");
    assert_eq!(applied["result"]["fills"]["islands"], 0, "{applied}");

    // A grid of stitching vias.
    let plan = mcp
        .call("pcb_stitch_plan", json!({ "session_id": id, "pitch_mm": 4.0 }))
        .await;
    println!("STITCH grid plan {}", plan["result"]["stitching"]);
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["kind"], "stitch");
    let placed = plan["result"]["stitching"]["placed"].as_u64().unwrap();
    assert!(placed >= 8, "{plan}");
    let vias_before = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["vias"]
        .as_array()
        .map_or(0, |v| v.len());
    let applied = apply_board(&mut mcp, &id, &plan, &key("grid")).await;
    println!(
        "STITCH grid applied: verified {} problems {} drc {} fills {}",
        applied["result"]["verified"],
        applied["result"]["problems"],
        applied["result"]["drc"]["after"]["by_type"],
        applied["result"]["fills"]["islands"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["drc"]["new_violations_total"], 0, "{applied}");
    let vias_after = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["vias"]
        .as_array()
        .map_or(0, |v| v.len());
    assert_eq!(vias_after, vias_before + placed as usize);
    // The vias join the two pours: GND is one pocket.
    let conn = mcp
        .call(
            "pcb_connectivity",
            json!({ "session_id": id, "nets": ["GND"], "all": true }),
        )
        .await;
    assert_eq!(gnd_pockets(&conn), 1, "{conn}");

    // A row along the edge, locked; the places the grid took are kept clear.
    let plan = mcp
        .call(
            "pcb_stitch_plan",
            json!({ "session_id": id, "pattern": "edge", "pitch_mm": 3.0, "inset_mm": 1.2, "locked": true }),
        )
        .await;
    println!("STITCH edge plan {}", plan["result"]["stitching"]);
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("edge")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["drc"]["new_violations_total"], 0, "{applied}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// A render tool's result and the width and height of the PNG it returned.
async fn render(mcp: &mut Mcp, tool: &str, arguments: Value) -> (Value, (u32, u32)) {
    use base64::Engine;
    let response = mcp
        .request("tools/call", json!({ "name": tool, "arguments": arguments }))
        .await;
    let result = response["result"]["structuredContent"].clone();
    let size = response["result"]["content"]
        .as_array()
        .and_then(|c| c.iter().find(|c| c["type"] == "image"))
        .and_then(|i| i["data"].as_str())
        .map(|data| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
            // THINGSVU_RENDER_DIR keeps the images, to look at them.
            if let Ok(dir) = std::env::var("THINGSVU_RENDER_DIR") {
                let n = std::fs::read_dir(&dir).map_or(0, |d| d.count());
                let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{n:02}-{tool}.png")), &bytes);
            }
            // The IHDR chunk: width and height, big-endian, after the signature and chunk header.
            let be = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
            (be(16), be(20))
        })
        .unwrap_or((0, 0));
    (result, size)
}

/// Phase 15.8: angled and zoomed board renders; schematic renders cropped to the drawing, sized by
/// width or zoom, and from a read-only session on a locked file; IPC-2581, ODB++, and an IPC-D-356
/// netlist; a PCBWay fab package.
#[tokio::test]
async fn live_renders_and_exchange_exports() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("render", false);
    let dir = pcb.parent().unwrap().to_owned();
    let schematic = dir.join("regulator.kicad_sch");
    let mut mcp = Mcp::start().await;

    // Board renders.
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    for bad in [
        json!({ "session_id": id, "view": "fisheye" }),
        json!({ "session_id": id, "rotate": [10, 20] }),
        json!({ "session_id": id, "rotate": [0, 0, 400] }),
        json!({ "session_id": id, "zoom": 20 }),
    ] {
        let r = mcp.call("pcb_render", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    let (iso, iso_size) = render(
        &mut mcp,
        "pcb_render",
        json!({ "session_id": id, "view": "isometric", "width": 800, "height": 600 }),
    )
    .await;
    println!("RENDER isometric {}", iso["result"]);
    assert_eq!(iso["ok"], true, "{iso}");
    assert_eq!(iso["result"]["perspective"], true);
    assert_eq!(iso["result"]["rotate"], json!([-45.0, 0.0, 45.0]));
    // kicad-cli renders a little smaller than asked; the result says the real size.
    assert_eq!(iso["result"]["width"], iso_size.0);
    assert_eq!(iso["result"]["height"], iso_size.1);
    assert!(
        iso_size.0 >= 760 && iso_size.0 <= 800 && iso_size.1 >= 560 && iso_size.1 <= 600,
        "{iso_size:?}"
    );
    let (zoomed, zoomed_size) = render(
        &mut mcp,
        "pcb_render",
        json!({ "session_id": id, "side": "bottom", "zoom": 2.0, "rotate": [0, 0, 90], "width": 640, "height": 480 }),
    )
    .await;
    assert_eq!(zoomed["ok"], true, "{zoomed}");
    assert_eq!(zoomed["result"]["width"], zoomed_size.0);
    assert!(zoomed_size.0 >= 600 && zoomed_size.0 <= 640, "{zoomed_size:?}");

    // The exchange formats (the board is unrouted, so the checks are accepted).
    let export = mcp
        .call(
            "pcb_export",
            json!({ "session_id": id, "outputs": ["ipc2581", "odb", "netlist"],
                    "accept_problems": true, "acceptance_note": "test: unrouted board" }),
        )
        .await;
    println!("RENDER export {}", export["result"]["verification"]);
    assert_eq!(export["ok"], true, "{export}");
    assert_eq!(export["result"]["exported"], true, "{export}");
    let exchange = dir.join("fab").join("exchange");
    let xml = std::fs::read_to_string(exchange.join("regulator-ipc2581.xml")).unwrap();
    assert!(xml.contains("<IPC-2581"), "IPC-2581 XML");
    let odb = std::fs::read(exchange.join("regulator-odb.zip")).unwrap();
    assert!(odb.starts_with(b"PK"), "ODB++ is a zip");
    let ipc = std::fs::read_to_string(exchange.join("regulator-netlist.ipc")).unwrap();
    assert!(
        ipc.lines().any(|l| l.starts_with("327") || l.starts_with("317")),
        "{ipc}"
    );
    assert!(ipc.contains("GND"), "net names in the netlist");

    // A PCBWay package (it needs an outline to read its Gerbers back): its BOM and placement columns.
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": -10, "y_mm": -8 } }),
        )
        .await;
    assert_eq!(outline["ok"], true, "{outline}");
    let applied = apply_board(
        &mut mcp,
        &id,
        &outline,
        &format!("render-outline-{}", std::process::id()),
    )
    .await;
    assert_eq!(applied["ok"], true, "{applied}");
    let package = mcp
        .call(
            "pcb_fab_package",
            json!({ "session_id": id, "preset": "pcbway", "accept_problems": true, "acceptance_note": "test" }),
        )
        .await;
    println!("RENDER pcbway {}", package["result"]["files"]);
    assert_eq!(package["ok"], true, "{package}");
    let fab = dir.join("fab");
    let cpl = std::fs::read_to_string(fab.join("regulator-cpl.csv")).unwrap();
    assert!(cpl.starts_with("Designator,Mid X,Mid Y,Layer,Rotation"), "{cpl}");
    let bom = std::fs::read_to_string(fab.join("regulator-bom.csv")).unwrap();
    assert!(
        bom.lines().next().unwrap().contains("Manufacturer Part Number"),
        "{bom}"
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;

    // Schematic renders.
    let s = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "file" }),
        )
        .await;
    let sid = s["result"]["session_id"].clone();
    for bad in [
        json!({ "session_id": sid, "width": 50 }),
        json!({ "session_id": sid, "zoom": 9 }),
        json!({ "session_id": sid, "width": 800, "dpi": 100 }),
        json!({ "session_id": sid, "margin_mm": -1 }),
    ] {
        let r = mcp.call("sch_render", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    let (page, (pw, ph)) = render(&mut mcp, "sch_render", json!({ "session_id": sid, "crop": false })).await;
    assert_eq!(page["ok"], true, "{page}");
    assert!(page["result"]["cropped_to"].is_null());
    let (cropped, (cw, ch)) = render(&mut mcp, "sch_render", json!({ "session_id": sid })).await;
    println!("RENDER schematic page {pw}x{ph}, cropped {}", cropped["result"]);
    assert_eq!(cropped["ok"], true, "{cropped}");
    assert!(
        cw < pw && ch < ph,
        "the crop is smaller than the page: {cw}x{ch} of {pw}x{ph}"
    );
    let (_, (ww, _)) = render(&mut mcp, "sch_render", json!({ "session_id": sid, "width": 900 })).await;
    assert!((ww as i64 - 900).abs() <= 12, "about 900 pixels wide: {ww}");
    let zoomed = mcp.call("sch_render", json!({ "session_id": sid, "zoom": 2.0 })).await;
    assert_eq!(zoomed["result"]["dpi"], 300, "{zoomed}");
    mcp.call("session_close", json!({ "session_id": sid })).await;

    // A file the editor has locked renders from a read-only session.
    std::fs::write(dir.join("~regulator.kicad_sch.lck"), "{}").unwrap();
    let ro = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "file", "read_only": true }),
        )
        .await;
    assert_eq!(ro["ok"], true, "{ro}");
    let (locked, (lw, _)) = render(
        &mut mcp,
        "sch_render",
        json!({ "session_id": ro["result"]["session_id"] }),
    )
    .await;
    assert_eq!(locked["ok"], true, "{locked}");
    assert!(lw > 100);
    mcp.call("session_close", json!({ "session_id": ro["result"]["session_id"] }))
        .await;
}

/// Phase 15 exit: one board finished with tools only. Outline and placement; the connector J1,
/// hand-edited so it no longer matches its library entry, updated from the library; a ground pour
/// on both layers; stitching vias; the silkscreen tidied. Then checked: GND is one pocket with no
/// island, the silkscreen has nothing left over, and DRC has no error the outline and placement
/// did not already have.
#[tokio::test]
async fn live_phase15_board_is_finished_with_tools_only() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("finish", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-finish-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let step = |name: &str, r: &Value| {
        println!(
            "FINISH {name}: verified {} problems {}",
            r["result"]["verified"], r["result"]["problems"]
        );
        assert_eq!(r["ok"], true, "{name}: {r}");
        assert_eq!(r["result"]["verified"], true, "{name}: {r}");
    };

    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "corner_radius_mm": 1,
                    "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    step("outline", &apply_board(&mut mcp, &id, &outline, &key("outline")).await);
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    step("place", &apply_board(&mut mcp, &id, &place, &key("place")).await);
    let drc_placed = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "summary_only": true }))
        .await;

    // J1 drifts from its library entry, and the update brings it back with its nets.
    let edit = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{ "reference": "J1",
                "pads": [{ "number": "1", "width_mm": 1.9, "height_mm": 1.9 }] }] }),
        )
        .await;
    step("hand edit", &apply_board(&mut mcp, &id, &edit, &key("edit")).await);
    let update = mcp
        .call(
            "pcb_footprint_update_plan",
            json!({ "session_id": id, "mismatched": true }),
        )
        .await;
    assert_eq!(update["ok"], true, "{update}");
    assert_eq!(update["result"]["operations"][0]["reference"], "J1", "{update}");
    step(
        "library update",
        &apply_board(&mut mcp, &id, &update, &key("update")).await,
    );

    // Ground on both layers, then stitching.
    let pour = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND" }] }),
        )
        .await;
    let poured = apply_board(&mut mcp, &id, &pour, &key("pour")).await;
    step("pour", &poured);
    let stitch = mcp
        .call("pcb_stitch_plan", json!({ "session_id": id, "pitch_mm": 4.0 }))
        .await;
    assert_eq!(stitch["ok"], true, "{stitch}");
    let stitched = apply_board(&mut mcp, &id, &stitch, &key("stitch")).await;
    step("stitch", &stitched);
    assert_eq!(stitched["result"]["fills"]["islands"], 0, "{stitched}");

    // The silkscreen.
    let tidy = mcp.call("pcb_silk_tidy_plan", json!({ "session_id": id })).await;
    println!(
        "FINISH tidy plan: before {} moved {} unplaced {}",
        tidy["result"]["findings_before"].as_array().map_or(0, |a| a.len()),
        tidy["result"]["moved"].as_array().map_or(0, |a| a.len()),
        tidy["result"]["unplaced"]
    );
    if tidy["ok"] == true {
        let tidied = apply_board(&mut mcp, &id, &tidy, &key("tidy")).await;
        step("tidy", &tidied);
        assert_eq!(
            tidied["result"]["silkscreen_after"]["problems"], 0,
            "nothing left on the silkscreen: {}",
            tidied["result"]["silkscreen_after"]
        );
    } else {
        assert!(
            tidy["error"]["message"].as_str().unwrap().contains("nothing to tidy"),
            "{tidy}"
        );
    }

    // Checked: one GND pocket, and no DRC error type worse than after placement.
    let conn = mcp
        .call(
            "pcb_connectivity",
            json!({ "session_id": id, "nets": ["GND"], "all": true }),
        )
        .await;
    assert_eq!(
        conn["result"]["nets"][0]["pockets"].as_array().unwrap().len(),
        1,
        "{conn}"
    );
    let drc = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "summary_only": true }))
        .await;
    println!(
        "FINISH DRC placed {} finished {}",
        drc_placed["result"]["by_type"], drc["result"]["by_type"]
    );
    let errors = |r: &Value| r["result"]["by_severity"]["error"].clone();
    let (before, after) = (errors(&drc_placed), errors(&drc));
    if let Some(after) = after.as_object() {
        for (kind, n) in after {
            if kind == "unconnected_items" {
                continue;
            }
            let was = before.get(kind).and_then(Value::as_u64).unwrap_or(0);
            assert!(
                n.as_u64().unwrap() <= was,
                "more '{kind}' errors than after placement: {drc}"
            );
        }
    }
    assert!(
        drc["result"]["unrouted"].as_u64().unwrap() < drc_placed["result"]["unrouted"].as_u64().unwrap(),
        "the pour and vias connect GND: {drc}"
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 16.2: impedance from the stackup. A board with no stackup uses KiCad's default (and
/// says so); a four-layer stackup in the file gives microstrip outside and stripline inside; net
/// classes are checked against targets in a live session.
#[tokio::test]
async fn live_impedance_from_the_stackup() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("impedance", false);
    let mut mcp = Mcp::start().await;
    let layer = |r: &Value, name: &str| {
        r["result"]["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["layer"] == name)
            .cloned()
            .unwrap_or_else(|| panic!("no {name}: {r}"))
    };

    // No stackup in the file: the default, and the usual 50 ohm width.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let fid = file["result"]["session_id"].clone();
    let plain = mcp.call("pcb_impedance", json!({ "session_id": fid })).await;
    println!("IMPEDANCE default {}", plain["result"]["layers"]);
    assert_eq!(plain["ok"], true, "{plain}");
    assert_eq!(plain["result"]["stackup"]["source"], "default");
    assert!(plain["warnings"].to_string().contains("default"), "{plain}");
    let top = layer(&plain, "F.Cu");
    assert_eq!(top["geometry"]["kind"], "microstrip");
    let w50 = top["width_for_50_ohms_mm"].as_f64().unwrap();
    assert!((2.6..=3.1).contains(&w50), "{w50}");
    for bad in [
        json!({ "session_id": fid, "layers": ["In7.Cu"] }),
        json!({ "session_id": fid, "width_mm": 0 }),
        json!({ "session_id": fid, "target_ohms": 500 }),
        json!({ "session_id": fid, "targets": [{ "net_class": "Default" }] }),
        json!({ "session_id": fid, "targets": [{ "net_class": "Nope", "single_ended_ohms": 50 }] }),
    ] {
        let r = mcp.call("pcb_impedance", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    mcp.call("pcb_close", json!({ "session_id": fid })).await;

    // A four-layer stackup written into a copy of the file.
    let four = pcb.with_file_name("four-layer.kicad_pcb");
    let text = std::fs::read_to_string(&pcb).unwrap().replacen(
        "(setup",
        "\t(setup\n\t\t(stackup\n\
         \t\t\t(layer \"F.Cu\" (type \"copper\") (thickness 0.035))\n\
         \t\t\t(layer \"dielectric 1\" (type \"prepreg\") (thickness 0.2104) (material \"7628\") (epsilon_r 4.4) (loss_tangent 0.02))\n\
         \t\t\t(layer \"In1.Cu\" (type \"copper\") (thickness 0.0175))\n\
         \t\t\t(layer \"dielectric 2\" (type \"core\") (thickness 1.065) (material \"FR4\") (epsilon_r 4.6) (loss_tangent 0.02))\n\
         \t\t\t(layer \"In2.Cu\" (type \"copper\") (thickness 0.0175))\n\
         \t\t\t(layer \"dielectric 3\" (type \"prepreg\") (thickness 0.2104) (material \"7628\") (epsilon_r 4.4) (loss_tangent 0.02))\n\
         \t\t\t(layer \"B.Cu\" (type \"copper\") (thickness 0.035))\n\
         \t\t)\n",
        1,
    );
    std::fs::write(&four, text).unwrap();
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": four, "provider": "file" }))
        .await;
    let fid = file["result"]["session_id"].clone();
    let r = mcp
        .call(
            "pcb_impedance",
            json!({ "session_id": fid, "target_ohms": 50, "diff_target_ohms": 90, "gap_mm": 0.2 }),
        )
        .await;
    println!("IMPEDANCE four layers {}", r["result"]["layers"]);
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["result"]["stackup"]["source"], "board");
    let outer = layer(&r, "F.Cu");
    let inner = layer(&r, "In1.Cu");
    assert_eq!(outer["geometry"]["kind"], "microstrip");
    assert_eq!(inner["geometry"]["kind"], "stripline");
    let (wo, wi) = (
        outer["width_for_target_mm"].as_f64().unwrap(),
        inner["width_for_target_mm"].as_f64().unwrap(),
    );
    // A 0.21 mm prepreg: about 0.35 to 0.45 mm outside; stripline between planes is narrower.
    assert!((0.3..=0.5).contains(&wo), "{wo}");
    assert!(wi < wo, "inner {wi} outer {wo}");
    assert!(inner["width_for_diff_target_mm"].as_f64().unwrap() > 0.0);
    // A width given: its impedance and delay.
    let r = mcp
        .call(
            "pcb_impedance",
            json!({ "session_id": fid, "layers": ["F.Cu"], "width_mm": wo, "gap_mm": 0.2 }),
        )
        .await;
    let row = layer(&r, "F.Cu");
    assert!((row["z0_ohms"].as_f64().unwrap() - 50.0).abs() <= 0.2, "{row}");
    assert!(row["zdiff_ohms"].as_f64().unwrap() < 100.0, "{row}");
    assert!(row["delay_ps_per_mm"].as_f64().unwrap() > 5.0, "{row}");
    mcp.call("pcb_close", json!({ "session_id": fid })).await;

    // Live: the stackup from KiCad, and the net classes against targets.
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let r = mcp
        .call(
            "pcb_impedance",
            json!({ "session_id": id, "targets": [
                { "net_class": "Default", "single_ended_ohms": 50, "differential_ohms": 90 }
            ] }),
        )
        .await;
    println!(
        "IMPEDANCE live classes {} stackup {}",
        r["result"]["class_checks"], r["result"]["stackup"]["source"]
    );
    assert_eq!(r["ok"], true, "{r}");
    let checks = r["result"]["class_checks"].as_array().unwrap();
    let se = checks
        .iter()
        .find(|c| c["kind"] == "single_ended" && c["layer"] == "F.Cu")
        .unwrap();
    // A 0.2 mm track on 1.5 mm of FR-4 is far above 50 ohms; the check fails and says what passes.
    assert_eq!(se["pass"], false, "{se}");
    assert!(se["ohms"].as_f64().unwrap() > 100.0, "{se}");
    assert!(se["width_that_passes_mm"].as_f64().unwrap() > 2.0, "{se}");
    assert!(checks.iter().any(|c| c["kind"] == "differential"), "{r}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 16.3: layout checks in pcb_review. A wide VBUS track on the bottom slots the ground pour;
/// a +3V3 track on the top crosses the slot and drops to the bottom through a via with no ground
/// via near it; the pours are not stitched; +3V3 is asked to carry 3 A on 0.2 mm. Each is found,
/// and stitching clears what it should.
#[tokio::test]
async fn live_review_finds_layout_problems() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("layout", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-layout-{n}-{}", std::process::id());
    let codes = |r: &Value| -> Vec<String> {
        r["result"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["code"].as_str().unwrap().to_owned())
            .collect()
    };

    // A file session: no fill, so only the current check runs.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let fr = mcp
        .call(
            "pcb_review",
            json!({ "session_id": file["result"]["session_id"], "currents": [{ "net": "/VBUS", "amps": 1 }] }),
        )
        .await;
    assert_eq!(fr["ok"], true, "{fr}");
    assert_eq!(fr["result"]["layout_checks"]["ran"], false, "{fr}");
    for bad in [
        json!({ "session_id": file["result"]["session_id"], "currents": [{ "net": "NOPE", "amps": 1 }] }),
        json!({ "session_id": file["result"]["session_id"], "currents": [{ "net": "/VBUS", "amps": 0 }] }),
        json!({ "session_id": file["result"]["session_id"], "stitch_cell_mm": 0.5 }),
    ] {
        let r = mcp.call("pcb_review", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;

    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    // Placed on a 36 x 28 mm board, then the board made taller, so its bottom is free for the
    // test tracks.
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );
    let taller = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 40, "height_mm": 52, "origin": { "x_mm": 100, "y_mm": 80 },
                    "replace": true }),
        )
        .await;
    assert_eq!(taller["ok"], true, "{taller}");
    assert_eq!(apply_board(&mut mcp, &id, &taller, &key("taller")).await["ok"], true);
    let routes = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [
                { "net": "/VBUS", "width_mm": 2.0, "points": [
                    { "x_mm": 106, "y_mm": 118, "layer": "B.Cu" }, { "x_mm": 134, "y_mm": 118 } ] },
                { "net": "+3V3", "width_mm": 0.2, "points": [
                    { "x_mm": 120, "y_mm": 110, "layer": "F.Cu" }, { "x_mm": 120, "y_mm": 126, "layer": "B.Cu" },
                    { "x_mm": 126, "y_mm": 126 } ] }
            ] }),
        )
        .await;
    println!("LAYOUT routes {}", routes["result"]["routes"]);
    assert_eq!(routes["ok"], true, "{routes}");
    assert_eq!(apply_board(&mut mcp, &id, &routes, &key("routes")).await["ok"], true);
    let pour = mcp
        .call(
            "pcb_zone_plan",
            json!({ "session_id": id, "zones": [{ "net": "GND" }] }),
        )
        .await;
    let poured = apply_board(&mut mcp, &id, &pour, &key("pour")).await;
    assert_eq!(poured["ok"], true, "{poured}");

    let review = mcp
        .call(
            "pcb_review",
            json!({ "session_id": id, "currents": [{ "net": "+3V3", "amps": 3 }, { "net": "/VBUS", "amps": 2 }] }),
        )
        .await;
    println!(
        "LAYOUT review {} summary {}",
        review["result"]["issues"], review["result"]["layout_checks"]
    );
    assert_eq!(review["ok"], true, "{review}");
    assert_eq!(review["result"]["layout_checks"]["ran"], true);
    let found = codes(&review);
    assert!(found.contains(&"RETURN_PATH_GAP".to_owned()), "{found:?}");
    assert!(found.contains(&"STITCHING_SPARSE".to_owned()), "{found:?}");
    assert!(found.contains(&"NO_RETURN_VIA".to_owned()), "{found:?}");
    let narrow: Vec<&Value> = review["result"]["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["code"] == "TRACK_TOO_NARROW")
        .collect();
    assert!(narrow.iter().any(|i| i["references"][0] == "+3V3"), "{narrow:?}");
    assert!(
        !narrow
            .iter()
            .any(|i| i["references"][0] == "/VBUS" && i["message"].as_str().unwrap().contains("B.Cu")),
        "2 mm is wide enough for 2 A: {narrow:?}"
    );

    // Stitching: the sparse squares and the lonely layer change go.
    let stitch = mcp
        .call("pcb_stitch_plan", json!({ "session_id": id, "pitch_mm": 4.0 }))
        .await;
    assert_eq!(stitch["ok"], true, "{stitch}");
    assert_eq!(apply_board(&mut mcp, &id, &stitch, &key("stitch")).await["ok"], true);
    let again = mcp.call("pcb_review", json!({ "session_id": id })).await;
    println!("LAYOUT after stitching {}", again["result"]["layout_checks"]);
    let found = codes(&again);
    assert!(!found.contains(&"STITCHING_SPARSE".to_owned()), "{found:?}");
    assert!(!found.contains(&"NO_RETURN_VIA".to_owned()), "{found:?}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// The pair fixture (two connectors and a /D+ /D- pair between them) copied to a scratch folder.
fn pair_fixture(name: &str) -> std::path::PathBuf {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/pair-board");
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-pair-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(source.join("pair.kicad_pcb"), dir.join("pair.kicad_pcb")).unwrap();
    dir.join("pair.kicad_pcb")
}

/// The pair fixture with a resistor in each side, on the way from J1 to J2.
fn through_fixture(name: &str) -> std::path::PathBuf {
    let pcb = pair_fixture(name);
    let board = std::fs::read_to_string(&pcb).unwrap().replace("\r\n", "\n");
    // J2 is on the nets after the resistors.
    let j2 = board.rfind("\t(footprint ").unwrap();
    let (before, after) = board.split_at(j2);
    let after = after
        .replace("\"/D+\"", "\"/AFTER_A\"")
        .replace("\"/D-\"", "\"/AFTER_B\"");
    let resistor = |reference: &str, y: f64, a: &str, b: &str| {
        let pad = |n: u8, x: f64, net: &str| {
            format!("\t\t(pad \"{n}\" smd rect (at {x} 0) (size 0.8 0.9) (layers \"F.Cu\" \"F.Mask\" \"F.Paste\") (net \"{net}\"))\n")
        };
        format!(
            "\t(footprint \"Resistor_SMD:R_0603_1608Metric\"\n\t\t(layer \"F.Cu\")\n\t\t(at 115 {y})\n\t\t(property \"Reference\" \"{reference}\" (at 0 -1.4 0) (layer \"F.SilkS\") (effects (font (size 0.8 0.8) (thickness 0.12))))\n\t\t(attr smd)\n{}{}\t)\n",
            pad(1, -0.8, a),
            pad(2, 0.8, b)
        )
    };
    let text = format!(
        "{before}{}{}{after}",
        resistor("R1", 111.0, "/D+", "/AFTER_A"),
        resistor("R2", 113.0, "/D-", "/AFTER_B")
    );
    std::fs::write(&pcb, text).unwrap();
    pcb
}

/// Phase 28: a pair routed through a series resistor in each side, with the lengths matched over the
/// whole path.
#[tokio::test]
async fn live_pair_through_series_parts() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = through_fixture("through");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let ask = |through: Value| json!({ "session_id": id, "pair": "/D", "start": ["J1.1", "J1.2"], "end": ["J2.1", "J2.2"], "through": through, "max_skew_mm": 0.02 });
    // Without the parts, and with them the wrong way round.
    for bad in [
        json!([]),
        json!([{ "p": "R2", "n": "R1" }]),
        json!([{ "p": "J9", "n": "R2" }]),
    ] {
        let r = mcp.call("pcb_diff_pair_plan", ask(bad)).await;
        assert_eq!(r["ok"], false, "{r}");
    }
    let plan = mcp
        .call(
            "pcb_diff_pair_plan",
            ask(json!([{ "p": "R1", "n": "R2", "waypoints": [{ "x_mm": 122, "y_mm": 115 }] }])),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    println!(
        "THROUGH matched {} sections {}",
        plan["result"]["matched"], plan["result"]["sections"]
    );
    assert_eq!(plan["result"]["within_max_skew"], true, "{plan}");
    let key = format!("pcb-through-{}", std::process::id());
    let applied = apply_board(&mut mcp, &id, &plan, &key).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["drc"]["unrouted_after"], 0, "{applied}");
    // From the board itself: both resistors are alike, so the tracks alone must match.
    let list = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let length = |nets: [&str; 2]| -> f64 {
        let along = |t: &Value, axis: &str| t["to"][axis].as_f64().unwrap() - t["from"][axis].as_f64().unwrap();
        list["result"]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| nets.iter().any(|n| t["net"] == *n))
            .map(|t| along(t, "x").hypot(along(t, "y")))
            .sum()
    };
    let (p, n) = (length(["/D+", "/AFTER_A"]), length(["/D-", "/AFTER_B"]));
    println!("THROUGH lengths {p:.3} {n:.3}");
    assert!(p > 15.0 && (p - n).abs() <= 0.021, "{p} {n}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 16.1: a pair routed together, measured, and its mismatch removed with a meander; and the
/// pairs of a routed KiCad demo board measured.
#[tokio::test]
async fn live_differential_pairs() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = pair_fixture("route");
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-pair-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let measure = |r: &Value| r["result"]["pairs"][0].clone();

    let before = mcp.call("pcb_diff_pairs", json!({ "session_id": id })).await;
    assert_eq!(before["ok"], true, "{before}");
    assert_eq!(before["result"]["count"], 1, "{before}");
    assert_eq!(measure(&before)["pair"]["name"], "/D");
    assert_eq!(measure(&before)["routed"], false);

    for bad in [
        json!({ "session_id": id, "pair": "/X", "start": ["J1.1", "J1.2"], "end": ["J2.1", "J2.2"] }),
        json!({ "session_id": id, "pair": "/D", "start": ["J1.2", "J1.1"], "end": ["J2.1", "J2.2"] }),
        json!({ "session_id": id, "pair": "/D", "start": ["J1.1"], "end": ["J2.1", "J2.2"] }),
        json!({ "session_id": id, "pair": "/D", "start": ["J1.1", "J1.2"], "end": ["J2.1", "J2.2"],
                "waypoints": [{ "x_mm": 120, "y_mm": 110 }, { "x_mm": 108, "y_mm": 111 }] }),
    ] {
        let r = mcp.call("pcb_diff_pair_plan", bad.clone()).await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    let plan = mcp
        .call(
            "pcb_diff_pair_plan",
            json!({ "session_id": id, "pair": "/D", "start": ["J1.1", "J1.2"], "end": ["J2.1", "J2.2"],
                    "waypoints": [{ "x_mm": 113, "y_mm": 110 }, { "x_mm": 118, "y_mm": 115 }] }),
        )
        .await;
    println!(
        "PAIR plan: p {} n {} mismatch {} width {} gap {}",
        plan["result"]["p_length_mm"],
        plan["result"]["n_length_mm"],
        plan["result"]["mismatch_mm"],
        plan["result"]["width_mm"],
        plan["result"]["gap_mm"]
    );
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("route")).await;
    println!(
        "PAIR route applied: verified {} problems {} new DRC {}",
        applied["result"]["verified"], applied["result"]["problems"], applied["result"]["drc"]["new_violations"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["drc"]["unrouted_after"], 0, "{applied}");

    let routed = mcp.call("pcb_diff_pairs", json!({ "session_id": id })).await;
    let m = measure(&routed);
    println!("PAIR measured {m}");
    assert_eq!(m["routed"], true, "{m}");
    let gap = plan["result"]["gap_mm"].as_f64().unwrap();
    assert!(
        (m["gap_mean_mm"].as_f64().unwrap() - gap).abs() < 0.005,
        "the gap is the class's: {m}"
    );
    assert!(m["coupled_mm"].as_f64().unwrap() > 15.0, "{m}");
    // The centre line bends one way and back, so the two sides come out equally long.
    assert!(m["mismatch_mm"].as_f64().unwrap().abs() < 0.01, "{m}");

    // A meander on /D+ to a target length (1 mm more), then the pair matched: /D- gets one too.
    let wrong = mcp
        .call("pcb_length_match_plan", json!({ "session_id": id, "net": "/D+" }))
        .await;
    assert_eq!(wrong["ok"], false, "{wrong}");
    let target = m["p_length_mm"].as_f64().unwrap() + 1.0;
    let longer = mcp
        .call(
            "pcb_length_match_plan",
            json!({ "session_id": id, "net": "/D+", "target_length_mm": target }),
        )
        .await;
    println!("PAIR target plan {}", longer["result"]);
    assert_eq!(longer["ok"], true, "{longer}");
    let applied = apply_board(&mut mcp, &id, &longer, &key("target")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let m = measure(&mcp.call("pcb_diff_pairs", json!({ "session_id": id })).await);
    println!("PAIR after the target {m}");
    assert!((m["p_length_mm"].as_f64().unwrap() - target).abs() < 0.01, "{m}");
    assert!(m["findings"].to_string().contains("differ by"), "{m}");
    let matched = mcp
        .call("pcb_length_match_plan", json!({ "session_id": id, "pair": "/D" }))
        .await;
    println!("PAIR match plan {}", matched["result"]);
    assert_eq!(matched["ok"], true, "{matched}");
    assert_eq!(matched["result"]["net"], "/D-", "the shorter side: {matched}");
    let applied = apply_board(&mut mcp, &id, &matched, &key("match")).await;
    println!(
        "PAIR match applied: verified {} problems {}",
        applied["result"]["verified"], applied["result"]["problems"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after = measure(&mcp.call("pcb_diff_pairs", json!({ "session_id": id })).await);
    println!("PAIR after matching {after}");
    assert!(after["mismatch_mm"].as_f64().unwrap().abs() < 0.01, "{after}");
    assert!(
        after["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| !f.as_str().unwrap().contains("differ by")),
        "{after}"
    );
    let again = mcp
        .call("pcb_length_match_plan", json!({ "session_id": id, "pair": "/D" }))
        .await;
    assert_eq!(again["ok"], false, "nothing left to match: {again}");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;

    // A routed demo board from the KiCad install, read from its file: its USB pairs measured.
    let installs = kicad_cli_runner::discover(&[]).await;
    let demo = installs.iter().find_map(|i| {
        let d = i.cli.parent()?.parent()?.join("share/kicad/demos/stickhub");
        d.join("StickHub.kicad_pcb").is_file().then_some(d)
    });
    let Some(demo) = demo else {
        println!("PAIR the StickHub demo is not installed; skipped its part");
        return;
    };
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-pair-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["StickHub.kicad_pcb", "StickHub.kicad_pro"] {
        std::fs::copy(demo.join(f), dir.join(f)).unwrap();
    }
    let file = mcp
        .call(
            "pcb_open",
            json!({ "pcb_path": dir.join("StickHub.kicad_pcb"), "provider": "file" }),
        )
        .await;
    let all = mcp
        .call("pcb_diff_pairs", json!({ "session_id": file["result"]["session_id"] }))
        .await;
    let pairs = all["result"]["pairs"].as_array().unwrap();
    for p in pairs {
        println!(
            "PAIR demo {}: P {} N {} mismatch {} coupled {} gap {} class {}/{} findings {}",
            p["pair"]["name"],
            p["p_length_mm"],
            p["n_length_mm"],
            p["mismatch_mm"],
            p["coupled_mm"],
            p["gap_mean_mm"],
            p["class_width_mm"],
            p["class_gap_mm"],
            p["findings"]
        );
    }
    assert!(pairs.len() >= 8, "{all}");
    assert!(pairs.iter().all(|p| p["routed"] == true), "{all}");
    assert!(pairs.iter().any(|p| p["coupled_mm"].as_f64().unwrap() > 5.0), "{all}");
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;
}

/// Phase 13: an outlined, placed board is refused for export while it is unrouted, exported when
/// the user accepts that, read as a mechanical model, and, once autorouted (when Freerouting is
/// set up), packaged for JLCPCB with every check passing.
#[tokio::test]
async fn live_board_is_exported() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("export", false);
    let fab = pcb.parent().unwrap().join("fab");
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-export-{n}-{}", std::process::id());

    // The file as it is (no outline, nothing routed), through the file provider: refused.
    let file = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let refused = mcp
        .call("pcb_export", json!({ "session_id": file["result"]["session_id"] }))
        .await;
    assert_eq!(refused["result_state"], "rejected", "{refused}");
    assert_eq!(
        refused["result"]["blocking"],
        json!(["outline_closed", "drc"]),
        "{refused}"
    );
    mcp.call("pcb_close", json!({ "session_id": file["result"]["session_id"] }))
        .await;

    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 44, "height_mm": 34, "origin": { "x_mm": 100, "y_mm": 80 },
                    "mounting_holes": "corners", "hole_inset_mm": 3.5 }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // Unrouted: refused, nothing written.
    let refused = mcp.call("pcb_export", json!({ "session_id": id })).await;
    println!("EXPORT REFUSED {}", refused["result"]["checks"]);
    assert_eq!(refused["result_state"], "rejected", "{refused}");
    assert_eq!(refused["result"]["blocking"], json!(["drc"]), "{refused}");
    let checks = refused["result"]["checks"].as_array().unwrap();
    let status = |id: &str| checks.iter().find(|c| c["id"] == id).unwrap()["status"].clone();
    assert_eq!(status("outline_closed"), "pass");
    assert_eq!(status("bom_lines"), "pass", "the holes need no BOM line: {refused}");
    assert!(!fab.exists());

    // Accepted by the user: everything written and read back.
    let all = json!(["gerbers", "drill", "positions", "step", "pdf", "svg", "mechanical"]);
    let exported = mcp
        .call(
            "pcb_export",
            json!({ "session_id": id, "outputs": all, "accept_problems": true,
                    "acceptance_note": "test: exporting before routing to look at the plots" }),
        )
        .await;
    println!("EXPORT {}", exported["result"]["verification"]);
    assert_eq!(exported["result_state"], "done", "{exported}");
    assert_eq!(exported["result"]["accepted_problems"], true);
    let verification = exported["result"]["verification"].as_array().unwrap();
    assert!(verification.iter().all(|v| v["ok"] == true), "{exported}");
    let drill = verification.iter().find(|v| v["what"] == "drill holes").unwrap();
    assert!(
        drill["detail"].as_str().unwrap().starts_with("6 holes"),
        "J1's two pins and four mounting holes: {drill}"
    );
    let positions = verification.iter().find(|v| v["what"] == "positions").unwrap();
    assert!(
        positions["detail"].as_str().unwrap().starts_with("11 parts"),
        "the mounting holes are not placed by the assembler: {positions}"
    );
    let gerbers: Vec<String> = std::fs::read_dir(fab.join("gerbers"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        gerbers.len(),
        12,
        "nine layers, the job file, two drill files: {gerbers:?}"
    );
    for f in [
        "assembly/regulator-pos.csv",
        "3d/regulator.step",
        "3d/regulator-mechanical.json",
        "plots/regulator.pdf",
    ] {
        assert!(fab.join(f).is_file(), "{f}");
    }
    let report: Value =
        serde_json::from_str(&std::fs::read_to_string(fab.join("regulator-checks.json")).unwrap()).unwrap();
    assert_eq!(
        report["accepted_by_user"]["note"],
        "test: exporting before routing to look at the plots"
    );

    let mech = mcp.call("pcb_mechanical_info", json!({ "session_id": id })).await;
    println!("MECHANICAL {}", mech["result"]["connectors"]);
    assert_eq!(mech["ok"], true, "{mech}");
    let m = &mech["result"];
    assert_eq!(m["format"], "thingsvu.mechanical/1");
    assert_eq!(m["board"]["thickness_mm"], 1.6);
    assert_eq!(m["board"]["outline_closed"], true);
    assert_eq!(m["mounting_holes"].as_array().unwrap().len(), 4, "{m}");
    assert_eq!(m["connectors"][0]["reference"], "J1");
    assert_eq!(m["connectors"][0]["edge"], "left", "{m}");
    assert!(
        m["step_path"]
            .as_str()
            .unwrap()
            .replace('\\', "/")
            .ends_with("fab/3d/regulator.step"),
        "{m}"
    );
    assert_eq!(m["components"].as_array().unwrap().len(), 11);

    // The package, with the open connections accepted: tied to no file while the board is unsaved,
    // and to the saved one after.
    let package = json!({ "session_id": id, "accept_problems": true, "acceptance_note": "test: not routed" });
    let unsaved = mcp.call("pcb_fab_package", package.clone()).await;
    println!(
        "PACKAGE UNSAVED {} {}",
        unsaved["result"]["verification"], unsaved["result"]["made_from"]
    );
    assert_eq!(unsaved["result_state"], "done", "{unsaved}");
    assert_eq!(
        unsaved["result"]["made_from"]["board"]["sha256"],
        Value::Null,
        "{unsaved}"
    );
    assert!(unsaved["warnings"].to_string().contains("pcb_save"), "{unsaved}");
    mcp.call("pcb_save", json!({ "session_id": id })).await;
    let saved = mcp.call("pcb_fab_package", package).await;
    assert_eq!(saved["result_state"], "done", "{saved}");
    let read_report = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(fab.join("regulator-checks.json")).unwrap()).unwrap()
    };
    let made = read_report()["package"].clone();
    println!("PACKAGE SAVED {made}");
    assert_eq!(made["made_from"]["board"]["sha256"], sha256_of(&pcb).as_str(), "{made}");
    assert_eq!(
        made["made_from"]["sheets"],
        json!([{ "file": "regulator.kicad_sch", "sha256": sha256_of(&pcb.with_extension("kicad_sch")), "why": null }])
    );
    for f in made["files"].as_array().unwrap() {
        assert_eq!(
            f["sha256"],
            sha256_of(&fab.join(f["path"].as_str().unwrap())).as_str(),
            "{f}"
        );
    }
    let bom = std::fs::read_to_string(fab.join("regulator-bom.csv")).unwrap();
    println!("PACKAGE BOM {bom}");
    // A later export of one kind keeps what the package was made from.
    mcp.call(
        "pcb_export",
        json!({ "session_id": id, "outputs": ["mechanical"], "accept_problems": true }),
    )
    .await;
    assert_eq!(read_report()["package"], made);

    if !freerouting_configured() {
        eprintln!("the rest needs Freerouting (install.ps1 -FreeroutingOnly)");
        return;
    }
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    println!(
        "EXPORT AUTOROUTE router {} minimum {} warnings {}",
        plan["result"]["router"], plan["result"]["minimum_width"], plan["result"]["warnings"]
    );
    let routed = apply_board(&mut mcp, &id, &plan, &key("route")).await;
    assert_eq!(routed["result"]["drc"]["unrouted_after"], 0, "{routed}");

    // Routed: every blocking check passes, and the JLCPCB package is made without accepting anything.
    let package = mcp.call("pcb_fab_package", json!({ "session_id": id })).await;
    println!(
        "PACKAGE {} {}",
        package["result"]["checks"], package["result"]["verification"]
    );
    assert_eq!(package["result_state"], "done", "{package}");
    assert_eq!(package["result"]["accepted_problems"], false);
    let zip = fab.join("regulator-fab.zip");
    assert!(zip.is_file());
    let cpl = std::fs::read_to_string(fab.join("regulator-cpl.csv")).unwrap();
    assert!(
        cpl.starts_with("Designator,Val,Package,Mid X,Mid Y,Rotation,Layer"),
        "{cpl}"
    );
    let bom = std::fs::read_to_string(fab.join("regulator-bom.csv")).unwrap();
    assert!(
        bom.starts_with("\"Comment\",\"Designator\",\"Footprint\",\"LCSC Part #\""),
        "{bom}"
    );
    let report: Value =
        serde_json::from_str(&std::fs::read_to_string(fab.join("regulator-checks.json")).unwrap()).unwrap();
    assert_eq!(report["accepted_by_user"], Value::Null);
}

/// Phase 14.9: the steps of the ESP32-S3 session that were once done by editing `.kicad_*` files,
/// each done with a tool on one project: part data in the schematic, the board brought in from it,
/// net classes, routes (one locked), a checkpoint, a rip-up that spares the locked track, the diff,
/// a restore, and DRC. The test opens no project file itself.
#[tokio::test]
async fn live_the_file_edit_steps_of_a_real_session_are_tool_calls() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("replay", true);
    let schematic = pcb.with_extension("kicad_sch");
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("replay-{n}-{}", std::process::id());

    // 1. Schematic: what the order still needs, recorded as fields; ends saved.
    let sch = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "provider": "headless" }),
        )
        .await;
    assert_eq!(sch["ok"], true, "{sch}");
    let sid = sch["result"]["session_id"].clone();
    let review = mcp.call("bom_review", json!({ "session_id": sid })).await;
    assert!(
        review["result"]["issues"].to_string().contains("MISSING_MPN"),
        "{review}"
    );
    let plan = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": sid, "edits": [
                { "reference": "C1", "fields": { "MPN": "GRM21BR61A106KE19", "Manufacturer": "Murata" } },
                { "reference": "R3", "fields": { "DNP": "yes" } },
            ] }),
        )
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = mcp
        .call(
            "sch_apply_plan",
            json!({ "session_id": sid, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": key("fields") }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(mcp.call("sch_save", json!({ "session_id": sid })).await["ok"], true);
    let found = mcp.call("sym_search", json!({ "query": "ldo 3.3v", "limit": 3 })).await;
    assert_eq!(found["ok"], true, "{found}");
    mcp.call("session_close", json!({ "session_id": sid })).await;

    // 2. Board: brought in from the schematic, outlined, placed.
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let update = mcp
        .call("pcb_update_from_schematic_plan", json!({ "session_id": id }))
        .await;
    assert_eq!(update["result"]["can_apply"], true, "{update}");
    assert_eq!(
        apply_board(&mut mcp, &id, &update, &key("update")).await["result"]["verified"],
        true
    );
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // 3. Net classes, then tracks (the first locked).
    let rules = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id,
                    "net_classes": [{ "name": "Power", "track_width_mm": 0.5, "clearance_mm": 0.25 }],
                    "assign": [{ "net": "GND", "class": "Power" }] }),
        )
        .await;
    assert_eq!(rules["ok"], true, "{rules}");
    assert_eq!(
        apply_board(&mut mcp, &id, &rules, &key("rules")).await["result"]["verified"],
        true
    );
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let mut routes = Vec::new();
    for (_, net) in nets["result"]["nets"].as_object().unwrap() {
        let pads = net["pads"].as_array().unwrap();
        if pads.len() == 2 {
            let route = json!({ "points": [{ "pad": pads[0] }, { "pad": pads[1] }] });
            let one = mcp
                .call("pcb_route_plan", json!({ "session_id": id, "routes": [route.clone()] }))
                .await;
            if one["ok"] == true {
                routes.push(route);
            }
        }
    }
    assert!(routes.len() >= 2, "two simple routes are needed");
    routes[0]["locked"] = json!(true);
    let route = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": routes }))
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &route, &key("route")).await["result"]["verified"],
        true
    );
    assert_eq!(mcp.call("pcb_save", json!({ "session_id": id })).await["ok"], true);
    let routed = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    let tracks_before = routed["result"]["track_count"].as_u64().unwrap();
    let locked_before = routed["result"]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["locked"] == true)
        .count();
    assert!(locked_before >= 1 && (locked_before as u64) < tracks_before, "{routed}");

    // 4. A rip-up with a copy taken first; the locked track stays.
    let rip = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "action": "delete", "select": { "all": true } }),
        )
        .await;
    assert_eq!(rip["ok"], true, "{rip}");
    let applied = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": id, "plan_id": rip["result"]["plan_id"], "confirm": true,
                    "idempotency_key": key("rip"), "checkpoint": "before the rip-up" }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after_rip = mcp.call("pcb_list_tracks", json!({ "session_id": id })).await;
    assert_eq!(after_rip["result"]["track_count"], locked_before, "{after_rip}");

    // 5. What changed since the copy, then back to it; the open session is reloaded.
    let diff = mcp
        .call("checkpoint_diff", json!({ "session_id": id, "checkpoint": "latest" }))
        .await;
    assert_eq!(diff["ok"], true, "{diff}");
    assert_eq!(mcp.call("pcb_save", json!({ "session_id": id })).await["ok"], true);
    let restored = mcp
        .call(
            "checkpoint_restore",
            json!({ "session_id": id, "checkpoint": "latest", "confirm": true }),
        )
        .await;
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(
        mcp.call("pcb_list_tracks", json!({ "session_id": id })).await["result"]["track_count"],
        tracks_before,
        "the tracks are back"
    );
    let reloaded = mcp.call("pcb_reload", json!({ "session_id": id })).await;
    assert_eq!(reloaded["ok"], true, "{reloaded}");
    let rules_now = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    assert!(
        rules_now["result"]["net_classes"].to_string().contains("Power"),
        "{rules_now}"
    );

    // 6. DRC says how many problems there are, without the list.
    let drc = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "summary_only": true }))
        .await;
    assert_eq!(drc["ok"], true, "{drc}");
    assert!(
        pcb.parent().unwrap().join(".thingsvu").join("checkpoints").is_dir(),
        "the copies are kept next to the project"
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 15.1: the page and title block of a schematic are planned, applied, and read back, and
/// nothing else on the sheet changes (the netlist is the same before and after).
#[tokio::test]
async fn live_page_and_title_block_through_the_file_provider() {
    page_flow("file").await;
}

#[tokio::test]
async fn live_page_and_title_block_through_the_api() {
    page_flow("headless").await;
}

async fn page_flow(provider: &str) {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-page-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let schematic = dir.join("page.kicad_sch");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": schematic, "create": true, "provider": provider }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let key = |n: &str| format!("page-{provider}-{n}-{}", std::process::id());
    let apply = |mcp_plan: &Value, n: &str| json!({ "session_id": id, "plan_id": mcp_plan["result"]["plan_id"], "confirm": true, "idempotency_key": key(n) });
    let circuit: Value = serde_json::from_str(include_str!("../../../docs/examples/regulator-3v3.json")).unwrap();
    let plan = mcp
        .call("sch_plan_changes", json!({ "session_id": id, "circuit": circuit }))
        .await;
    let applied = mcp.call("sch_apply_plan", apply(&plan, "build")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let nets_before = mcp.call("sch_get_netlist", json!({ "session_id": id })).await["result"]["nets"].clone();

    // Refusals.
    for bad in [
        json!({ "session_id": id }),
        json!({ "session_id": id, "size": "A9" }),
        json!({ "session_id": id, "width_mm": 200 }),
        json!({ "session_id": id, "size": "A3", "width_mm": 200, "height_mm": 150 }),
        json!({ "session_id": id, "width_mm": 5, "height_mm": 150 }),
        json!({ "session_id": id, "comments": { "10": "x" } }),
        json!({ "session_id": id, "comments": { "first": "x" } }),
        json!({ "session_id": id, "size": "A4", "orientation": "landscape" }),
    ] {
        let r = mcp.call("sch_page_plan", bad.clone()).await;
        let refused = r["ok"] == false || r["result"]["can_apply"] == false;
        assert!(refused, "{bad}: {r}");
    }

    // A3, portrait, and a title block.
    let plan = mcp
        .call(
            "sch_page_plan",
            json!({ "session_id": id, "size": "a3", "orientation": "portrait",
                    "title": "Regulator \"3V3\"", "date": "2026-11-01", "revision": "B",
                    "company": "Thingsvu", "comments": { "1": "first", "9": "ninth" } }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let changes = plan["result"]["sheet"]["changes"].to_string();
    assert!(
        changes.contains("A3, portrait") && changes.contains("comment 9"),
        "{plan}"
    );
    assert_eq!(
        plan["result"]["counts"]["symbols"], 0,
        "nothing else is in the plan: {plan}"
    );
    let applied = mcp.call("sch_apply_plan", apply(&plan, "a3")).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let again = mcp
        .call(
            "sch_page_plan",
            json!({ "session_id": id, "size": "A3", "orientation": "portrait", "title": "Regulator \"3V3\"" }),
        )
        .await;
    assert!(
        again["result"]["findings"].to_string().contains("NOTHING_TO_CHANGE"),
        "the page is read back as set: {again}"
    );

    // A page too small for the circuit is planned with a warning, and moves nothing.
    let small = mcp
        .call(
            "sch_page_plan",
            json!({ "session_id": id, "width_mm": 60, "height_mm": 60 }),
        )
        .await;
    assert_eq!(small["result"]["can_apply"], true, "{small}");
    assert!(
        small["result"]["findings"].to_string().contains("PARTS_OFF_PAGE"),
        "{small}"
    );

    // A custom page, a cleared comment, and a stale plan.
    let custom = mcp
        .call(
            "sch_page_plan",
            json!({ "session_id": id, "width_mm": 200, "height_mm": 150, "comments": { "9": "" } }),
        )
        .await;
    assert_eq!(custom["ok"], true, "{custom}");
    println!(
        "PAGE ({provider}) custom plan findings: {}",
        custom["result"]["findings"]
    );
    let stale = mcp
        .call("sch_page_plan", json!({ "session_id": id, "size": "A2" }))
        .await;
    let applied = mcp.call("sch_apply_plan", apply(&custom, "custom")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let refused = mcp.call("sch_apply_plan", apply(&stale, "stale")).await;
    assert_eq!(
        refused["ok"], false,
        "a plan made before the page changed is stale: {refused}"
    );
    assert_eq!(refused["error"]["code"], "STALE_PLAN", "{refused}");

    // The file says the same, and the circuit is as it was.
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let text = std::fs::read_to_string(&schematic).unwrap();
    println!(
        "PAGE ({provider}) file: {:?}",
        text.lines()
            .filter(|l| l.contains("(paper") || l.contains("(comment"))
            .collect::<Vec<_>>()
    );
    assert!(text.contains("(paper \"User\""), "{text}");
    assert!(text.contains("(title \"Regulator \\\"3V3\\\"\")"), "{text}");
    assert!(
        text.contains("(comment 1 \"first\")") && !text.contains("(comment 9"),
        "{text}"
    );
    assert_eq!(
        mcp.call("sch_get_netlist", json!({ "session_id": id })).await["result"]["nets"],
        nets_before,
        "only the page changed"
    );
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    assert_eq!(erc["ok"], true, "{erc}");
    mcp.call("session_close", json!({ "session_id": id })).await;
}

/// A copy of one of KiCad's demo projects, or None when the install does not have it.
fn demo_copy(demo: &str, tag: &str) -> Option<std::path::PathBuf> {
    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                copy_dir(&e.path(), &to.join(e.file_name()));
            } else {
                std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
            }
        }
    }
    let source = std::path::Path::new(r"D:\Program Files\KiCad\10.99\share\kicad\demos").join(demo);
    if !source.is_dir() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-demo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&source, &dir);
    Some(dir)
}

/// Phase 17.2: the sheets of the multichannel demo, read per sheet.
#[tokio::test]
async fn live_hierarchy_read_tools() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let Some(dir) = demo_copy("multichannel", "read") else {
        return;
    };
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": dir.join("multichannel_mixer.kicad_sch"), "provider": "headless" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    let h = mcp.call("sch_hierarchy", json!({ "session_id": id })).await;
    assert_eq!(h["ok"], true, "{h}");
    let r = &h["result"];
    println!(
        "HIER sheets {} shared {} findings {}",
        r["sheets"], r["shared_files"], r["findings"]
    );
    assert_eq!(r["hierarchical"], true);
    assert_eq!(r["count"], 5);
    assert_eq!(r["sheets"][1]["path"], "/CH1/");
    assert_eq!(
        r["shared_files"]["channel_strip.kicad_sch"].as_array().unwrap().len(),
        4
    );
    let pins = &r["sheet_symbols"][0]["pins"];
    assert_eq!(pins[0]["name"], "OUT", "{h}");
    assert_eq!(pins[0]["has_label"], true, "{h}");

    let root = mcp.call("sch_list_symbols", json!({ "session_id": id })).await;
    let ch2 = mcp
        .call("sch_list_symbols", json!({ "session_id": id, "sheet": "CH2" }))
        .await;
    let all = mcp
        .call("sch_list_symbols", json!({ "session_id": id, "sheet": "all" }))
        .await;
    let count = |v: &Value| v["result"]["count"].as_u64().unwrap();
    println!(
        "HIER symbols: root {} CH2 {} all {}",
        count(&root),
        count(&ch2),
        count(&all)
    );
    assert_eq!(count(&all), count(&root) + 4 * count(&ch2));
    assert!(ch2["result"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["sheet_path"] == "/CH2/"));
    let first = ch2["result"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| !s["reference"].as_str().unwrap().starts_with('#'))
        .unwrap()
        .clone();
    let pins = mcp
        .call(
            "sch_get_symbol_pins",
            json!({ "session_id": id, "sheet": "/CH2/", "symbol": first["reference"] }),
        )
        .await;
    assert_eq!(pins["ok"], true, "{pins}");
    let wrong = mcp
        .call(
            "sch_get_symbol_pins",
            json!({ "session_id": id, "symbol": first["reference"] }),
        )
        .await;
    assert_eq!(wrong["ok"], false, "CH2's reference is not on the root: {wrong}");
    let bad = mcp
        .call("sch_list_symbols", json!({ "session_id": id, "sheet": "CH9" }))
        .await;
    assert_eq!(bad["ok"], false);
    assert!(bad["error"]["message"].as_str().unwrap().contains("/CH1/"), "{bad}");

    let layout = mcp
        .call("sch_describe_layout", json!({ "session_id": id, "sheet": "/CH3/" }))
        .await;
    assert_eq!(layout["ok"], true, "{layout}");
    let review = mcp
        .call("sch_review", json!({ "session_id": id, "sheet": "/CH3/" }))
        .await;
    assert_eq!(review["ok"], true, "{review}");
    println!(
        "HIER review of CH3: parts {} tidy {} hierarchy {}",
        review["result"]["parts"], review["result"]["tidy"]["possible"], review["result"]["hierarchy"]
    );
    assert_eq!(review["result"]["sheet"], "/CH3/");
    assert_eq!(review["result"]["tidy"]["possible"], false);
    assert_eq!(review["result"]["hierarchy"]["sheets"], 5);
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    let names: Vec<String> = nets["result"]["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        names.iter().any(|n| n == "/CH1/OUT"),
        "a net named by the channels' hierarchical label: {names:?}"
    );
    // Phase 17.8: the BOM holds every sheet's parts, each instance's references.
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await.to_string();
    assert!(
        bom.contains("\"C1\"") && bom.contains("\"C40\""),
        "root and CH4 parts in the BOM: {bom}"
    );
    mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Applies a schematic plan with a fresh key and returns the result.
/// The reference of the BOM line with this value.
async fn ref_of_value(mcp: &mut Mcp, id: &Value, value: &str) -> String {
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await;
    bom["result"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["value"] == value)
        .and_then(|r| r["references"][0].as_str())
        .unwrap_or_else(|| panic!("no {value} in {bom}"))
        .to_owned()
}

async fn apply_sch_plan(mcp: &mut Mcp, id: &Value, plan: &Value, key: &str) -> Value {
    assert_eq!(plan["ok"], true, "{plan}");
    mcp.call(
        "sch_apply_plan",
        json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": key }),
    )
    .await
}

/// Phase 17.3: labels of every kind in a sheet the multichannel demo uses four times, on the
/// headless and the file provider.
#[tokio::test]
async fn live_labels_in_a_shared_sheet() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let Some(dir) = demo_copy("multichannel", "labels") else {
        return;
    };
    let root = dir.join("multichannel_mixer.kicad_sch");
    let mut mcp = Mcp::start().await;
    for provider in ["headless", "file"] {
        let opened = mcp
            .call("session_open", json!({ "schematic_path": root, "provider": provider }))
            .await;
        assert_eq!(opened["ok"], true, "{opened}");
        let id = opened["result"]["session_id"].clone();
        let key = |n: &str| format!("labels-{provider}-{n}-{}", std::process::id());
        // A pin on an unnamed net in each channel, found through CH2's layout.
        let layout = mcp
            .call("sch_describe_layout", json!({ "session_id": id, "sheet": "/CH2/" }))
            .await;
        let mut free = Vec::new();
        for part in layout["result"]["parts"].as_array().unwrap() {
            for pin in part["pins"].as_array().unwrap() {
                if pin["net"].as_str().is_some_and(|n| n.starts_with("Net-(")) {
                    free.push(format!(
                        "{}.{}",
                        part["reference"].as_str().unwrap(),
                        pin["number"].as_str().unwrap()
                    ));
                }
            }
        }
        let nets_of = |v: &Value| -> Vec<(String, Vec<String>)> {
            v["result"]["nets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| {
                    (
                        n["name"].as_str().unwrap().to_owned(),
                        n["pins"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|p| format!("{}.{}", p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()))
                            .collect(),
                    )
                })
                .collect()
        };
        println!("LABELS {provider}: free pins in CH2 {:?}", &free[..free.len().min(6)]);
        let (local_pin, global_pin) = (
            free[0].clone(),
            free.iter()
                .find(|p| !p.starts_with(free[0].split('.').next().unwrap()))
                .unwrap()
                .clone(),
        );
        let tag = if provider == "headless" { "H" } else { "F" };

        // A local label in a shared sheet: every channel's net gets the name, with its path.
        let text = format!("TAP{tag}");
        let plan = mcp
            .call(
                "sch_label_plan",
                json!({ "session_id": id, "sheet": "/CH2/", "add": [{ "text": text, "pin": local_pin }] }),
            )
            .await;
        println!(
            "LABELS {provider} local plan nets {}",
            plan["result"]["expected_nets"].as_array().map(|a| a.len()).unwrap_or(0)
        );
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("local")).await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let nets = nets_of(&mcp.call("sch_get_netlist", json!({ "session_id": id })).await);
        for ch in ["CH1", "CH2", "CH3", "CH4"] {
            assert!(
                nets.iter().any(|(n, _)| *n == format!("/{ch}/{text}")),
                "{ch}: {nets:?}"
            );
        }

        // A global label in the shared sheet joins the four channels' nets into one.
        let text = format!("BUS{tag}");
        let plan = mcp
            .call(
                "sch_label_plan",
                json!({ "session_id": id, "sheet": "CH3", "add": [{ "text": text, "pin": global_pin, "kind": "global", "shape": "bidirectional" }] }),
            )
            .await;
        // The pin is CH2's reference; on CH3 the same part has another one.
        assert_eq!(plan["result"]["can_apply"], false, "{plan}");
        assert!(plan.to_string().contains("LABEL_UNKNOWN_PIN"), "{plan}");
        let plan = mcp
            .call(
                "sch_label_plan",
                json!({ "session_id": id, "sheet": "CH2", "add": [{ "text": text, "pin": global_pin, "kind": "global", "shape": "bidirectional" }] }),
            )
            .await;
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("global")).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let nets = nets_of(&mcp.call("sch_get_netlist", json!({ "session_id": id })).await);
        let bus = nets
            .iter()
            .find(|(n, _)| *n == text)
            .unwrap_or_else(|| panic!("{nets:?}"));
        println!("LABELS {provider} global net {} pins {:?}", bus.0, bus.1);
        let pin_no = global_pin.split('.').nth(1).unwrap();
        assert!(
            bus.1.iter().filter(|p| p.ends_with(&format!(".{pin_no}"))).count() >= 4,
            "{bus:?}"
        );

        // A hierarchical label with no sheet pin of its name: applied, the net named in each channel.
        let hier_pin = free
            .iter()
            .find(|p| **p != local_pin && **p != global_pin)
            .unwrap()
            .clone();
        let plan = mcp
            .call(
                "sch_label_plan",
                json!({ "session_id": id, "sheet": "/CH2/", "add": [{ "text": format!("PORT{tag}"), "pin": hier_pin, "kind": "hierarchical", "shape": "output" }] }),
            )
            .await;
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("hier")).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let h = mcp.call("sch_hierarchy", json!({ "session_id": id })).await;
        let unused: Vec<&Value> = h["result"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["code"] == "HIER_LABEL_UNUSED")
            .collect();
        println!("LABELS {provider} hierarchy findings {}", h["result"]["findings"]);
        assert!(!unused.is_empty(), "the new port has no sheet pin yet: {h}");

        // A hierarchical label on the root is refused.
        let plan = mcp
            .call(
                "sch_label_plan",
                json!({ "session_id": id, "add": [{ "text": "NOWHERE", "pin": "R1.1", "kind": "hierarchical" }] }),
            )
            .await;
        let codes: Vec<String> = plan["result"]["findings"]
            .as_array()
            .map(|f| {
                f.iter()
                    .map(|f| f["code"].as_str().unwrap_or_default().to_owned())
                    .collect()
            })
            .unwrap_or_default();
        assert!(codes.iter().any(|c| c == "HIER_LABEL_ON_ROOT"), "{plan}");
        assert_eq!(plan["result"]["can_apply"], false, "{plan}");
        if provider == "headless" {
            mcp.call("sch_save", json!({ "session_id": id })).await;
        }
        mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
            .await;
    }
}

/// Phase 17.4: sheet symbols planned and applied on the multichannel demo, headless and file.
#[tokio::test]
async fn live_sheet_plans() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let Some(dir) = demo_copy("multichannel", "sheets") else {
        return;
    };
    let root = dir.join("multichannel_mixer.kicad_sch");
    let mut mcp = Mcp::start().await;
    for provider in ["headless", "file"] {
        let opened = mcp
            .call("session_open", json!({ "schematic_path": root, "provider": provider }))
            .await;
        assert_eq!(opened["ok"], true, "{opened}");
        let id = opened["result"]["session_id"].clone();
        let tag = if provider == "headless" { "h" } else { "f" };
        let key = |n: &str| format!("sheets-{provider}-{n}-{}", std::process::id());

        // A new sub-sheet with two pins.
        let name = format!("Probe_{tag}");
        let plan = mcp
            .call(
                "sch_sheet_plan",
                json!({ "session_id": id, "add": [{ "name": name, "x_mm": 200, "y_mm": 40,
                        "pins": [{ "name": "IN", "shape": "input" }, { "name": "OUT", "shape": "output" }] }] }),
            )
            .await;
        println!("SHEETS {provider} add plan {}", plan["result"]["findings"]);
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("add")).await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let h = mcp.call("sch_hierarchy", json!({ "session_id": id })).await;
        let path = format!("/{name}/");
        assert!(
            h["result"]["sheets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["path"] == path),
            "{h}"
        );
        assert!(dir.join(format!("probe_{tag}.kicad_sch")).is_file());
        assert!(
            h["result"]["findings"].to_string().contains("SHEET_PIN_UNMATCHED"),
            "{h}"
        );

        // A hierarchical label inside CH1, then CH1's pins synced and the new pin connected.
        let layout = mcp
            .call("sch_describe_layout", json!({ "session_id": id, "sheet": "/CH1/" }))
            .await;
        let mut free = None;
        'parts: for part in layout["result"]["parts"].as_array().unwrap() {
            for pin in part["pins"].as_array().unwrap() {
                if pin["net"].as_str().is_some_and(|n| n.starts_with("Net-(")) {
                    free = Some(format!(
                        "{}.{}",
                        part["reference"].as_str().unwrap(),
                        pin["number"].as_str().unwrap()
                    ));
                    break 'parts;
                }
            }
        }
        let port = format!("GAIN_{tag}");
        let plan = mcp
            .call(
                "sch_label_plan",
                json!({ "session_id": id, "sheet": "/CH1/", "add": [{ "text": port, "pin": free.unwrap(), "kind": "hierarchical", "shape": "input" }] }),
            )
            .await;
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("label")).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let root_layout = mcp.call("sch_describe_layout", json!({ "session_id": id })).await;
        let mut target = None;
        'root: for part in root_layout["result"]["parts"].as_array().unwrap() {
            for pin in part["pins"].as_array().unwrap() {
                if pin["net"].as_str().is_some_and(|n| n.starts_with("Net-(")) {
                    target = Some(format!(
                        "{}.{}",
                        part["reference"].as_str().unwrap(),
                        pin["number"].as_str().unwrap()
                    ));
                    break 'root;
                }
            }
        }
        let target = target.unwrap();
        let plan = mcp
            .call(
                "sch_sheet_plan",
                json!({ "session_id": id, "sync": [{ "sheet": "CH1" }],
                        "connect": [{ "sheet": "CH1", "pin": port, "to": target }] }),
            )
            .await;
        println!(
            "SHEETS {provider} sync plan edits {} ops {} findings {}",
            plan["result"]["sheet_edits"], plan["result"]["operations"], plan["result"]["findings"]
        );
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("sync")).await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
        let joined =
            nets["result"]["nets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|n| {
                    n["pins"].as_array().unwrap().iter().any(|p| {
                        format!("{}.{}", p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()) == target
                    })
                })
                .unwrap()
                .clone();
        println!("SHEETS {provider} joined net {}", joined);
        assert!(joined["pins"].as_array().unwrap().len() >= 3, "{joined}");

        // Moved, renamed, removed with its file.
        let plan = mcp
            .call(
                "sch_sheet_plan",
                json!({ "session_id": id, "move": [{ "sheet": name, "x_mm": 210, "y_mm": 60, "width_mm": 30, "height_mm": 15 }],
                        "rename": [{ "sheet": name, "to": format!("{name}_x") }] }),
            )
            .await;
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("move")).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let plan = mcp
            .call(
                "sch_sheet_plan",
                json!({ "session_id": id, "remove": [{ "sheet": format!("{name}_x"), "delete_file": true }] }),
            )
            .await;
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("remove")).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        assert!(!dir.join(format!("probe_{tag}.kicad_sch")).exists());
        if provider == "headless" {
            mcp.call("sch_save", json!({ "session_id": id })).await;
        }
        mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
            .await;
    }
}

/// Phase 17.6: a fifth channel as another instance of the channel sheet, then references made
/// unique per instance, headless and file.
#[tokio::test]
async fn live_repeated_sheet_annotated() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    for provider in ["headless", "file"] {
        let Some(dir) = demo_copy("multichannel", &format!("annotate-{provider}")) else {
            return;
        };
        let root = dir.join("multichannel_mixer.kicad_sch");
        let mut mcp = Mcp::start().await;
        if provider == "file" {
            // The demo is in KiCad 9's format; a headless save brings it to the current one.
            let o = mcp
                .call(
                    "session_open",
                    json!({ "schematic_path": root, "provider": "headless" }),
                )
                .await;
            let id = o["result"]["session_id"].clone();
            mcp.call("sch_save", json!({ "session_id": id })).await;
            mcp.call("session_close", json!({ "session_id": id })).await;
        }
        let opened = mcp
            .call("session_open", json!({ "schematic_path": root, "provider": provider }))
            .await;
        assert_eq!(opened["ok"], true, "{opened}");
        let id = opened["result"]["session_id"].clone();
        let key = |n: &str| format!("annotate-{provider}-{n}-{}", std::process::id());
        let plan = mcp
            .call(
                "sch_sheet_plan",
                json!({ "session_id": id, "add": [{ "name": "CH5", "file": "channel_strip.kicad_sch", "x_mm": 74.93, "y_mm": 100,
                        "width_mm": 40.64, "height_mm": 5.08, "pins": [{ "name": "OUT", "shape": "output" }] }] }),
            )
            .await;
        assert!(plan.to_string().contains("SHEET_NEEDS_ANNOTATION"), "{plan}");
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("add")).await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let ch5 = mcp
            .call("sch_list_symbols", json!({ "session_id": id, "sheet": "CH5" }))
            .await;
        let ch1 = mcp
            .call("sch_list_symbols", json!({ "session_id": id, "sheet": "CH1" }))
            .await;
        let refs = |v: &Value| -> std::collections::BTreeSet<String> {
            v["result"]["symbols"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["reference"].as_str().unwrap().to_owned())
                .filter(|r| !r.starts_with('#'))
                .collect()
        };
        println!(
            "ANNOTATE {provider} CH5 before {:?}",
            refs(&ch5).iter().take(5).collect::<Vec<_>>()
        );
        let _ = &ch1;
        let all = refs(
            &mcp.call("sch_list_symbols", json!({ "session_id": id, "sheet": "all" }))
                .await,
        );
        let mut others = std::collections::BTreeSet::new();
        for ch in ["CH1", "CH2", "CH3", "CH4"] {
            others.extend(refs(
                &mcp.call("sch_list_symbols", json!({ "session_id": id, "sheet": ch }))
                    .await,
            ));
        }
        let _ = all;
        assert!(
            !refs(&ch5).is_disjoint(&others),
            "a new instance repeats another's references"
        );

        let plan = mcp.call("sch_annotate_plan", json!({ "session_id": id })).await;
        let changes = plan["result"]["reference_changes"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0);
        println!(
            "ANNOTATE {provider} plan: {changes} changes, first {}",
            plan["result"]["reference_changes"][0]
        );
        assert!(changes > 20, "{plan}");
        let applied = apply_sch_plan(&mut mcp, &id, &plan, &key("annotate")).await;
        assert_eq!(applied["ok"], true, "{applied}");
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let ch5 = refs(
            &mcp.call("sch_list_symbols", json!({ "session_id": id, "sheet": "CH5" }))
                .await,
        );
        println!(
            "ANNOTATE {provider} CH5 after {:?}",
            ch5.iter().take(6).collect::<Vec<_>>()
        );
        let mut others = std::collections::BTreeSet::new();
        for ch in ["CH1", "CH2", "CH3", "CH4", "/"] {
            others.extend(refs(
                &mcp.call("sch_list_symbols", json!({ "session_id": id, "sheet": ch }))
                    .await,
            ));
        }
        assert!(ch5.is_disjoint(&others), "{ch5:?}");
        assert!(
            ch5.iter().all(|r| r.chars().any(|c| c == '6')),
            "page 6 numbers: {ch5:?}"
        );
        let again = mcp.call("sch_annotate_plan", json!({ "session_id": id })).await;
        assert!(again.to_string().contains("NOTHING_TO_CHANGE"), "{again}");
        let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
        assert!(
            !nets["result"]["nets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"].as_str().unwrap().ends_with("_1")),
            "no net is named twice once references are unique"
        );
        let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
        println!("ANNOTATE {provider} erc {}", erc["result"]["summary"]);
        mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
            .await;
    }
}

/// Phase 17.5: a hierarchical design built with plans: a root with a connector, a power sheet,
/// and a channel sheet used twice, headless and file.
#[tokio::test]
async fn live_hierarchical_design_from_plans() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let r = |id: &str, value: &str| json!({ "id": id, "library_id": "Device:R", "value": value, "footprint": "Resistor_SMD:R_0603_1608Metric" });
    let pin = |c: &str, p: &str| json!({ "component_id": c, "pin_number": p });
    for provider in ["headless", "file"] {
        let dir = std::env::temp_dir().join(format!("thingsvu-mcp-hier-build-{provider}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("mixer.kicad_sch");
        let mut mcp = Mcp::start().await;
        let opened = mcp
            .call(
                "session_open",
                json!({ "schematic_path": root, "create": true, "provider": provider }),
            )
            .await;
        assert_eq!(opened["ok"], true, "{opened}");
        let id = opened["result"]["session_id"].clone();
        let key = |n: &str| format!("hier-build-{provider}-{n}-{}", std::process::id());
        let step = |name: &'static str, plan: Value| (name, plan);
        let mut plans = Vec::new();
        plans.push(step(
            "root",
            json!({ "tool": "sch_plan_changes", "args": { "circuit": { "schema_version": 1, "name": "root",
                "components": [{ "id": "j1", "library_id": "Connector:Conn_01x03_Pin", "value": "IO", "footprint": "Connector_PinHeader_2.54mm:PinHeader_1x03_P2.54mm_Vertical" }],
                "nets": [{ "name": "SIG", "pins": [pin("j1", "1")] }, { "name": "GND", "pins": [pin("j1", "2")] }, { "name": "MIX", "pins": [pin("j1", "3")] }],
                "power_flags": ["GND"] } } }),
        ));
        plans.push(step(
            "sheets",
            json!({ "tool": "sch_sheet_plan", "args": { "add": [
                { "name": "Power", "x_mm": 120, "y_mm": 40 }, { "name": "Channel", "x_mm": 120, "y_mm": 80 }] } }),
        ));
        plans.push(step(
            "power",
            json!({ "tool": "sch_plan_changes", "args": { "sheet": "Power", "circuit": { "schema_version": 1, "name": "power",
                "components": [r("r1", "10k"), r("r2", "10k")],
                "nets": [{ "name": "VBUS", "pins": [pin("r1", "1")], "port": { "kind": "global", "shape": "input" } },
                         { "name": "VOUT", "pins": [pin("r1", "2"), pin("r2", "1")], "port": { "kind": "hierarchical", "shape": "output" } },
                         { "name": "GND", "pins": [pin("r2", "2")] }], "power_flags": ["VBUS"] } } }),
        ));
        plans.push(step(
            "channel",
            json!({ "tool": "sch_plan_changes", "args": { "sheet": "/Channel/", "circuit": { "schema_version": 1, "name": "channel",
                "components": [r("r1", "1k"), { "id": "c1", "library_id": "Device:C", "value": "100n", "footprint": "Capacitor_SMD:C_0603_1608Metric" }],
                "nets": [{ "name": "IN", "pins": [pin("r1", "1")], "port": { "kind": "hierarchical", "shape": "input" } },
                         { "name": "OUT", "pins": [pin("r1", "2"), pin("c1", "1")], "port": { "kind": "hierarchical", "shape": "output" } },
                         { "name": "GND", "pins": [pin("c1", "2")] }] } } }),
        ));
        plans.push(step(
            "wire",
            json!({ "tool": "sch_sheet_plan", "args": { "sync": [{ "sheet": "Power" }, { "sheet": "Channel" }],
                "connect": [{ "sheet": "Channel", "pin": "IN", "to": "J1.1" }, { "sheet": "Channel", "pin": "OUT", "to": "J1.3" }] } }),
        ));
        plans.push(step(
            "copy",
            json!({ "tool": "sch_sheet_plan", "args": { "add": [{ "name": "Channel2", "file": "channel.kicad_sch", "x_mm": 120, "y_mm": 110,
                "pins": [{ "name": "IN", "shape": "input" }, { "name": "OUT", "shape": "output" }] }] } }),
        ));
        plans.push(step("annotate", json!({ "tool": "sch_annotate_plan", "args": {} })));
        plans.push(step(
            "join",
            json!({ "tool": "sch_sheet_plan", "args": { "connect": [
                { "sheet": "Power", "pin": "VOUT", "to": "J1.1" }, { "sheet": "Channel2", "pin": "IN", "to": "J1.1" },
                { "sheet": "Channel2", "pin": "OUT", "to": "J1.3" }] } }),
        ));
        for (name, step) in plans {
            let mut args = step["args"].clone();
            args["session_id"] = id.clone();
            let plan = mcp.call(step["tool"].as_str().unwrap(), args).await;
            println!("BUILD {provider} {name}: findings {}", plan["result"]["findings"]);
            assert_eq!(plan["result"]["can_apply"], true, "{name}: {plan}");
            let applied = apply_sch_plan(&mut mcp, &id, &plan, &key(name)).await;
            assert_eq!(applied["ok"], true, "{name}: {applied}");
            assert_eq!(applied["result"]["verified"], true, "{name}: {applied}");
        }
        let h = mcp.call("sch_hierarchy", json!({ "session_id": id })).await;
        println!(
            "BUILD {provider} sheets {} findings {}",
            h["result"]["sheets"], h["result"]["findings"]
        );
        assert_eq!(h["result"]["count"], 4, "{h}");
        let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
        let sig = nets["result"]["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| {
                n["pins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["reference"] == "J1" && p["pin"] == "1")
            })
            .unwrap()
            .clone();
        let refs: std::collections::BTreeSet<String> = sig["pins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| format!("{}.{}", p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()))
            .collect();
        println!("BUILD {provider} J1.1 net {} {refs:?}", sig["name"]);
        // J1.1, both channels' R.1, and the divider's middle (R1.2 and R2.1 on the power sheet).
        assert!(refs.len() >= 5, "{refs:?}");
        let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
        println!("BUILD {provider} ERC {}", erc["result"]);
        assert_eq!(erc["result"]["errors"], 0, "{erc}");
        if provider == "headless" {
            mcp.call("sch_save", json!({ "session_id": id })).await;
            mcp.call("session_close", json!({ "session_id": id })).await;
            // Phase 17.8: the board from the hierarchy, one footprint per part of every instance,
            // and again after a re-annotation: the footprints follow their symbols.
            let pcb = dir.join("mixer.kicad_pcb");
            std::fs::write(
                &pcb,
                "(kicad_pcb (version 20261018) (generator \"pcbnew\") (generator_version \"10.99\")
)
",
            )
            .unwrap();
            let board = mcp
                .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
                .await;
            let bid = board["result"]["session_id"].clone();
            let mut refs_on_board = Vec::new();
            for round in ["first", "after-annotation"] {
                if round == "after-annotation" {
                    let o = mcp
                        .call("session_open", json!({ "schematic_path": root, "provider": "file" }))
                        .await;
                    let sid = o["result"]["session_id"].clone();
                    let plan = mcp
                        .call("sch_annotate_plan", json!({ "session_id": sid, "renumber_all": true }))
                        .await;
                    let applied = apply_sch_plan(&mut mcp, &sid, &plan, &key("reannotate")).await;
                    assert_eq!(applied["result"]["verified"], true, "{applied}");
                    mcp.call("session_close", json!({ "session_id": sid })).await;
                }
                let plan = mcp
                    .call("pcb_update_from_schematic_plan", json!({ "session_id": bid }))
                    .await;
                println!(
                    "BOARD {round}: new {} report {}",
                    plan["result"]["new_footprints"],
                    plan["result"]["report"]
                        .as_str()
                        .unwrap_or_default()
                        .lines()
                        .take(12)
                        .collect::<Vec<_>>()
                        .join(" | ")
                );
                assert_eq!(
                    plan["result"]["new_footprints"],
                    if round == "first" { 7 } else { 0 },
                    "{plan}"
                );
                let applied = mcp
                    .call("pcb_apply_plan", json!({ "session_id": bid, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": key(round) }))
                    .await;
                assert_eq!(applied["ok"], true, "{applied}");
                assert_eq!(applied["result"]["footprints_on_board"], 7, "{applied}");
                let fps = mcp.call("pcb_list_footprints", json!({ "session_id": bid })).await;
                let mut r: Vec<String> = fps["result"]["footprints"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| f["reference"].as_str().unwrap().to_owned())
                    .collect();
                r.sort();
                println!("BOARD {round}: {r:?}");
                let unique: std::collections::BTreeSet<&String> = r.iter().collect();
                assert_eq!(unique.len(), 7, "{r:?}");
                refs_on_board.push(r);
            }
            assert_ne!(
                refs_on_board[0], refs_on_board[1],
                "the re-annotation reached the board"
            );
            let cp = mcp
                .call("checkpoint_create", json!({ "session_id": bid, "label": "hierarchy" }))
                .await;
            println!("BOARD checkpoint {}", cp["result"]);
            assert!(
                cp.to_string().contains("power.kicad_sch") && cp.to_string().contains("channel.kicad_sch"),
                "{cp}"
            );
            mcp.call("pcb_close", json!({ "session_id": bid, "discard_unsaved": true }))
                .await;
        }
        mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
            .await;
    }
}

/// The synthetic parts of `tests/fixtures/parts`.
fn part_fixture(name: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/parts")
            .join(name),
    )
    .unwrap()
}

/// Phase 18: three parts that KiCad's libraries do not have are imported into a new project's
/// library (a module, a regulator with a placeholder 3D box, a USB-C connector on KiCad's own
/// footprint and model), checked, placed by a circuit plan, put on a board, rendered, and listed in
/// the BOM by part number; a footprint missing a pad is refused.
#[tokio::test]
async fn live_parts_imported_into_the_project_library() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-libimport-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sch = dir.join("gadget.kicad_sch");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": sch, "create": true, "provider": "headless" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    mcp.call("sch_save", json!({ "session_id": id })).await;

    // A broken footprint is refused.
    let broken = mcp
        .call(
            "lib_import_plan",
            json!({ "session_id": id, "parts": [{ "mpn": "TV-LDO33", "symbol_text": part_fixture("tv-ldo33.kicad_sym"),
                    "footprint_text": part_fixture("tv-broken.kicad_mod") }] }),
        )
        .await;
    assert_eq!(broken["ok"], true, "{broken}");
    assert_eq!(broken["result"]["can_apply"], false, "{broken}");
    assert!(broken.to_string().contains("PIN_WITHOUT_PAD"), "{broken}");
    let refused = mcp
        .call(
            "lib_apply_plan",
            json!({ "plan_id": broken["result"]["plan_id"], "confirm": true, "idempotency_key": format!("lib-broken-{}", std::process::id()) }),
        )
        .await;
    assert_eq!(refused["ok"], false, "{refused}");

    let plan = mcp
        .call(
            "lib_import_plan",
            json!({ "session_id": id, "parts": [
                { "mpn": "TV-LDO33", "symbol_text": part_fixture("tv-ldo33.kicad_sym"), "footprint_text": part_fixture("tv-ldo33.kicad_mod"),
                  "manufacturer": "Thingsvu Test Parts", "lcsc": "C000001", "description": "3.3 V LDO" },
                { "mpn": "TV-WIFI-MOD", "symbol_text": part_fixture("tv-wifi-mod.kicad_sym"), "footprint_text": part_fixture("tv-wifi-mod.kicad_mod"),
                  "manufacturer": "Thingsvu Test Parts" },
                { "mpn": "TV-USBC-6P", "symbol_text": part_fixture("tv-usbc-6p.kicad_sym"),
                  "use_footprint": "Connector_USB:USB_C_Receptacle_GCT_USB4125-xx-x_6P_TopMnt_Horizontal" } ] }),
        )
        .await;
    println!("LIB plan {}", plan["result"]);
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let parts = plan["result"]["plan"]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["model"]["kind"], "placeholder", "{plan}");
    assert_eq!(parts[0]["footprint_id"], "thingsvu:SOT95P280X110-5N");
    assert!(
        plan.to_string().contains("PAD_WITHOUT_PIN"),
        "the module's exposed pad: {plan}"
    );
    assert_eq!(
        parts[2]["footprint_id"],
        "Connector_USB:USB_C_Receptacle_GCT_USB4125-xx-x_6P_TopMnt_Horizontal"
    );
    let applied = mcp
        .call(
            "lib_apply_plan",
            json!({ "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": format!("lib-apply-{}", std::process::id()) }),
        )
        .await;
    println!("LIB applied {}", applied["result"]);
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert!(dir.join("libraries/thingsvu.kicad_sym").is_file());
    assert!(dir
        .join("libraries/thingsvu.3dshapes/SOT95P280X110-5N-placeholder.wrl")
        .is_file());
    let found = mcp
        .call("sym_search", json!({ "query": "TV-LDO33", "session_id": id }))
        .await;
    assert!(found.to_string().contains("thingsvu:TV-LDO33"), "{found}");
    let checked = mcp
        .call(
            "lib_check",
            json!({ "symbol": "thingsvu:TV-USBC-6P", "session_id": id }),
        )
        .await;
    assert_eq!(checked["result"]["ok"], true, "{checked}");

    // Placed by a circuit plan in the session that restarted to load the library.
    let pin = |c: &str, p: &str| json!({ "component_id": c, "pin_number": p });
    let circuit = json!({ "schema_version": 1, "name": "gadget",
        "components": [
            { "id": "j1", "library_id": "thingsvu:TV-USBC-6P", "value": "TV-USBC-6P" },
            { "id": "u1", "library_id": "thingsvu:TV-LDO33", "value": "TV-LDO33" },
            { "id": "u2", "library_id": "thingsvu:TV-WIFI-MOD", "value": "TV-WIFI-MOD" } ],
        "nets": [
            { "name": "VBUS", "pins": [pin("j1", "A9"), pin("j1", "B9"), pin("u1", "1"), pin("u1", "3")] },
            { "name": "GND", "pins": [pin("j1", "A12"), pin("j1", "B12"), pin("j1", "SH"), pin("u1", "2"), pin("u2", "9")] },
            { "name": "+3V3", "pins": [pin("u1", "5"), pin("u2", "1"), pin("u2", "2")] } ],
        "no_connects": [pin("j1", "A5"), pin("j1", "B5"), pin("u1", "4"), pin("u2", "3"), pin("u2", "4"), pin("u2", "5"), pin("u2", "6"), pin("u2", "7"), pin("u2", "8")] });
    let plan = mcp
        .call("sch_plan_changes", json!({ "session_id": id, "circuit": circuit }))
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = apply_sch_plan(&mut mcp, &id, &plan, &format!("lib-place-{}", std::process::id())).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await.to_string();
    for mpn in ["TV-LDO33", "TV-WIFI-MOD", "TV-USBC-6P", "C000001"] {
        assert!(bom.contains(mpn), "{mpn} in the BOM: {bom}");
    }
    assert!(
        !bom.contains("thingsvu_check"),
        "the identity record is not a BOM column: {bom}"
    );

    // Phase 22.5: each imported part shows where it came from and what was checked; a new
    // footprint makes it PART_CHANGED; the identity fields are the tools' own.
    let lib = std::fs::read_to_string(dir.join("libraries/thingsvu.kicad_sym")).unwrap();
    assert!(
        lib.contains("\"thingsvu_source\" \"text\""),
        "the library symbol keeps its source"
    );
    let review = mcp.call("bom_review", json!({ "session_id": id })).await;
    println!("IDENTITY {}", review["result"]["identity"]);
    let ids = review["result"]["identity"].as_array().unwrap().clone();
    assert_eq!(ids.len(), 3, "{review}");
    assert!(
        ids.iter().all(|p| p["state"] == "verified" && p["source"] == "text"),
        "{review}"
    );
    let ldo_ref = ref_of_value(&mut mcp, &id, "TV-LDO33").await;
    let changed = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": id, "edits": [{ "reference": ldo_ref, "fields": { "Footprint": "Package_TO_SOT_SMD:SOT-23-5" } }] }),
        )
        .await;
    let applied = apply_sch_plan(&mut mcp, &id, &changed, &format!("lib-change-{}", std::process::id())).await;
    assert_eq!(applied["ok"], true, "{applied}");
    let refused = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": id, "edits": [{ "reference": ldo_ref, "fields": { "thingsvu_source": "made up" } }] }),
        )
        .await;
    assert_eq!(
        refused["ok"], false,
        "the identity fields are the tools' own: {refused}"
    );
    let review = mcp.call("bom_review", json!({ "session_id": id })).await;
    let issues = review["result"]["issues"].to_string();
    println!("IDENTITY after {} issues {issues}", review["result"]["identity"]);
    assert!(
        review["result"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "PART_CHANGED" && i["references"][0] == ldo_ref.as_str()),
        "{issues}"
    );
    assert!(
        review["result"]["readiness"]["warnings"]
            .to_string()
            .contains("PART_CHANGED"),
        "{review}"
    );
    mcp.call("session_close", json!({ "session_id": id })).await;

    // On a board, with their footprints and models.
    let pcb = dir.join("gadget.kicad_pcb");
    std::fs::write(
        &pcb,
        "(kicad_pcb (version 20261018) (generator \"pcbnew\") (generator_version \"10.99\")\n)\n",
    )
    .unwrap();
    let board = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let bid = board["result"]["session_id"].clone();
    let update = mcp
        .call("pcb_update_from_schematic_plan", json!({ "session_id": bid }))
        .await;
    assert_eq!(update["result"]["new_footprints"], 3, "{update}");
    let applied = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session_id": bid, "plan_id": update["result"]["plan_id"], "confirm": true, "idempotency_key": format!("lib-board-{}", std::process::id()) }),
        )
        .await;
    assert_eq!(applied["result"]["footprints_on_board"], 3, "{applied}");
    let render = mcp
        .call(
            "pcb_render",
            json!({ "session_id": bid, "width": 800, "height": 600, "perspective": true }),
        )
        .await;
    assert_eq!(render["ok"], true, "{render}");
    let review = mcp.call("pcb_review", json!({ "session_id": bid })).await;
    println!("LIB board review {}", review["result"]["issues"]);
    assert!(review.to_string().contains("PLACEHOLDER_3D_MODEL"), "{review}");
    mcp.call("pcb_close", json!({ "session_id": bid, "discard_unsaved": true }))
        .await;
}

/// Phase 19.1 to 19.5: the regulator board's stackup, layer count, custom rules, a severity, and
/// predefined sizes written from plans and read back, live (headless) and in a file session.
#[tokio::test]
async fn live_board_setup_from_plans() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("setup-{n}-{}", std::process::id());
    let apply = |id: &Value, plan: &Value, k: String| json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": k });

    // Headless: two layers to four with a 1.6 mm stackup.
    let pcb = board_fixture("setup-live", false);
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let plan = mcp
        .call(
            "pcb_stackup_plan",
            json!({ "session_id": id, "preset": "four_layer_1_6", "finish": "ENIG", "target_thickness_mm": 1.6 }),
        )
        .await;
    println!(
        "SETUP stackup plan changes {} widths {}",
        plan["result"]["changes"], plan["result"]["width_50_ohm_mm"]
    );
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = mcp.call("pcb_apply_plan", apply(&id, &plan, key("stackup"))).await;
    println!("SETUP stackup applied {}", applied["result"]);
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert_eq!(applied["result"]["copper_layers"]["after"], 4, "{applied}");
    assert!(applied["result"]["checkpoint"].is_object(), "{applied}");
    let text = std::fs::read_to_string(&pcb).unwrap();
    assert!(text.contains("\"In2.Cu\"") && text.contains("0.2104") && text.contains("ENIG"));
    let again = mcp
        .call(
            "pcb_stackup_plan",
            json!({ "session_id": id, "preset": "four_layer_1_6", "finish": "ENIG" }),
        )
        .await;
    assert_eq!(again["result"]["can_apply"], false, "nothing left to change: {again}");

    // Custom rules: a condition KiCad cannot parse is refused, then a length rule DRC reports.
    let bad = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id, "custom_rules": [{ "name": "thingsvu:bad", "condition": "A.NetClas ==",
                    "constraints": [{ "kind": "length", "max": 1 }] }] }),
        )
        .await;
    let refused = mcp.call("pcb_apply_plan", apply(&id, &bad, key("bad"))).await;
    println!("SETUP bad rule {}", refused["error"]["message"]);
    assert_eq!(refused["ok"], false, "{refused}");
    let plan = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id,
                    "custom_rules": [{ "name": "thingsvu:short", "condition": "A.NetClass == 'Default'",
                                       "constraints": [{ "kind": "length", "max": 0.5 }] },
                                     { "name": "thingsvu:tiny_holes", "condition": "A.Type == 'Pad'",
                                       "constraints": [{ "kind": "hole_size", "max": 0.1 }] },
                                     { "name": "thingsvu:outer_width", "condition": "A.Type == 'Track'", "layer": "outer",
                                       "constraints": [{ "kind": "track_width", "min": 0.15 }] }],
                    "severities": { "silk_edge_clearance": "ignore" },
                    "track_sizes_mm": [0.8], "via_sizes": [{ "diameter_mm": 0.8, "drill_mm": 0.4 }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = mcp.call("pcb_apply_plan", apply(&id, &plan, key("rules"))).await;
    println!(
        "SETUP rules applied verified {} problems {}",
        applied["result"]["verified"], applied["result"]["problems"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let rules = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    println!(
        "SETUP rules read {} {} {}",
        rules["result"]["custom_rules"],
        rules["result"]["severities"]["silk_edge_clearance"],
        rules["result"]["track_sizes_mm"]
    );
    assert_eq!(rules["result"]["custom_rules"].as_array().unwrap().len(), 3, "{rules}");
    assert_eq!(rules["result"]["severities"]["silk_edge_clearance"], "ignore");
    let drc = mcp.call("pcb_run_drc", json!({ "session_id": id })).await;
    println!("SETUP DRC by type {}", drc["result"]["by_type"]);
    assert!(
        drc["result"]["by_type"].to_string().contains("drill_out_of_range"),
        "the hole size rule fires: {drc}"
    );
    mcp.call("pcb_save", json!({ "session_id": id })).await;
    mcp.call("pcb_close", json!({ "session_id": id })).await;
    let dru = std::fs::read_to_string(pcb.with_extension("kicad_dru")).unwrap();
    assert!(dru.contains("thingsvu:short") && dru.contains("(layer outer)"), "{dru}");

    // A file session: stackup values (not the layer count) and a custom rule.
    let pcb = board_fixture("setup-file", false);
    // The project file the file provider's rules live in: written by a headless save.
    let h = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    mcp.call("pcb_save", json!({ "session_id": h["result"]["session_id"] }))
        .await;
    mcp.call("pcb_close", json!({ "session_id": h["result"]["session_id"] }))
        .await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let refused = mcp
        .call("pcb_stackup_plan", json!({ "session_id": id, "copper_layers": 4 }))
        .await;
    let refused = mcp
        .call("pcb_apply_plan", apply(&id, &refused, key("file-layers")))
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    let plan = mcp
        .call(
            "pcb_stackup_plan",
            json!({ "session_id": id, "dielectrics": [{ "index": 0, "thickness_mm": 0.8, "epsilon_r": 4.3 }], "finish": "HAL lead-free" }),
        )
        .await;
    let applied = mcp.call("pcb_apply_plan", apply(&id, &plan, key("file-stackup"))).await;
    println!("SETUP file stackup {}", applied["result"]["stackup"]);
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let plan = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id, "custom_rules": [{ "name": "thingsvu:clear", "condition": "A.NetClass == 'Default'",
                    "constraints": [{ "kind": "clearance", "min": 0.2 }] }], "severities": { "silk_overlap": "warning" } }),
        )
        .await;
    let applied = mcp.call("pcb_apply_plan", apply(&id, &plan, key("file-rules"))).await;
    assert_eq!(applied["result"]["verified"], true, "{plan} {applied}");
    assert!(std::fs::read_to_string(pcb.with_extension("kicad_dru"))
        .unwrap()
        .contains("thingsvu:clear"));
    mcp.call("pcb_close", json!({ "session_id": id })).await;
}

/// Freerouting processes still running (by command line), for the cancel checks.
fn freerouting_processes() -> usize {
    #[cfg(windows)]
    {
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "@(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'freerouting' -and $_.Name -notmatch 'powershell' }).Count",
            ])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        let out = std::process::Command::new("pgrep")
            .args(["-fc", "freerouting"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
    }
}

/// Phase 19.6 to 19.10: the autoroute, DRC, and an export as background jobs with progress; a job
/// is waited on in steps and its plan applied; a second job on the board is refused while one runs;
/// a cancelled autoroute leaves no Freerouting process and no plan; a foreground autoroute reports
/// MCP progress to a client that gives a progress token, and a client's cancel ends the router.
#[tokio::test]
async fn live_long_operations_as_jobs() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") || !freerouting_configured() {
        eprintln!("skipped: set KICAD_LIVE=1 and set up Freerouting");
        return;
    }
    let pcb = board_fixture("jobs", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-jobs-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );
    let before = freerouting_processes();

    // 1. A background autoroute, waited on in short steps.
    let started = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "background": true, "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(started["ok"], true, "{started}");
    assert_eq!(started["result_state"], "partial", "{started}");
    let job = started["result"]["job"]["job_id"].clone();
    assert_eq!(started["result"]["job"]["state"], "running");
    let busy = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "background": true }))
        .await;
    assert_eq!(busy["ok"], false, "one job per board: {busy}");
    let mut progress: Vec<String> = Vec::new();
    let done = loop {
        let w = mcp.call("job_wait", json!({ "job_id": job, "wait_s": 1 })).await;
        assert_eq!(w["ok"], true, "{w}");
        let state = w["result"]["job"]["state"].as_str().unwrap().to_owned();
        if let Some(p) = w["result"]["job"]["progress"].as_str() {
            if progress.last().map(String::as_str) != Some(p) {
                progress.push(p.to_owned());
            }
        }
        if state != "running" {
            break w;
        }
    };
    println!("JOBS progress {progress:?}");
    println!("JOBS done {}", done["result"]["job"]);
    assert_eq!(done["result"]["job"]["state"], "done", "{done}");
    assert_eq!(done["result"]["job"]["fraction"], 1.0);
    let plan = done["result"]["outcome"].clone();
    assert_eq!(plan["ok"], true, "{plan}");
    assert!(progress.len() >= 2, "progress moved: {progress:?}");
    let status = mcp.call("job_status", json!({})).await;
    assert!(
        status["result"]["jobs"].to_string().contains(job.as_str().unwrap()),
        "{status}"
    );
    let applied = apply_board(&mut mcp, &id, &plan, &key("routed")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // 2. DRC and an export in the background.
    let drc = mcp
        .call(
            "pcb_run_drc",
            json!({ "session_id": id, "background": true, "summary_only": true }),
        )
        .await;
    let w = mcp
        .call(
            "job_wait",
            json!({ "job_id": drc["result"]["job"]["job_id"], "wait_s": 50 }),
        )
        .await;
    println!("JOBS drc {}", w["result"]["outcome"]["result"]);
    assert_eq!(w["result"]["job"]["state"], "done", "{w}");
    assert_eq!(w["result"]["outcome"]["ok"], true, "{w}");
    let out = pcb.parent().unwrap().join("jobs-fab");
    let export = mcp
        .call(
            "pcb_export",
            json!({ "session_id": id, "background": true, "outputs": ["step"], "output_dir": out,
                    "accept_problems": true, "acceptance_note": "test" }),
        )
        .await;
    assert_eq!(export["ok"], true, "{export}");
    let w = mcp
        .call(
            "job_wait",
            json!({ "job_id": export["result"]["job"]["job_id"], "wait_s": 50 }),
        )
        .await;
    println!("JOBS export {} {}", w["result"]["job"], w["result"]["outcome"]["ok"]);
    assert_ne!(w["result"]["job"]["state"], "running", "{w}");

    // 3. A cancelled autoroute: no Freerouting left, no plan.
    let started = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "background": true, "keep_existing": false, "passes": 200, "time_limit_s": 300 }),
        )
        .await;
    let job = started["result"]["job"]["job_id"].clone();
    for _ in 0..100 {
        let s = mcp.call("job_status", json!({ "job_id": job })).await;
        let p = s["result"]["job"]["progress"].as_str().unwrap_or_default().to_owned();
        if p.contains("routing pass") || p.contains("optimizing") || s["result"]["job"]["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let cancelled = mcp.call("job_cancel", json!({ "job_id": job })).await;
    println!("JOBS cancel {}", cancelled["result"]["job"]);
    if cancelled["ok"] == true {
        assert_eq!(cancelled["result"]["job"]["state"], "cancelled", "{cancelled}");
        assert_eq!(cancelled["result"]["outcome"]["ok"], false, "no plan: {cancelled}");
    } else {
        println!("JOBS the router finished before the cancel: {cancelled}");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(freerouting_processes(), before, "no Freerouting process is left");

    // 4. In the foreground with a progress token: MCP progress notifications arrive.
    let call_id = 9_000_001u64;
    mcp.send(json!({ "jsonrpc": "2.0", "id": call_id, "method": "tools/call",
                     "params": { "name": "pcb_autoroute_plan", "_meta": { "progressToken": "route-1" },
                                 "arguments": { "session_id": id, "keep_existing": false, "passes": 20, "time_limit_s": 180 } } }))
        .await;
    let mut notes = Vec::new();
    let response = loop {
        let line = tokio::time::timeout(Duration::from_secs(240), mcp.stdout.next_line())
            .await
            .expect("response timeout")
            .unwrap()
            .expect("server closed stdout");
        let message: Value = serde_json::from_str(&line).unwrap();
        if message["method"] == "notifications/progress" {
            notes.push(message["params"].clone());
        } else if message["id"] == json!(call_id) {
            break message;
        }
    };
    println!(
        "JOBS progress notifications {}: {:?}",
        notes.len(),
        notes.iter().map(|n| n["message"].clone()).collect::<Vec<_>>()
    );
    assert_eq!(response["result"]["structuredContent"]["ok"], true, "{response}");
    assert!(
        !notes.is_empty() && notes.iter().all(|n| n["progressToken"] == "route-1"),
        "{notes:?}"
    );

    // 5. In the foreground, cancelled by the client: the router ends.
    let call_id = 9_000_002u64;
    mcp.send(json!({ "jsonrpc": "2.0", "id": call_id, "method": "tools/call",
                     "params": { "name": "pcb_autoroute_plan",
                                 "arguments": { "session_id": id, "keep_existing": false, "passes": 200, "time_limit_s": 300 } } }))
        .await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    mcp.send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": call_id, "reason": "test" } }))
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let s = mcp.call("job_status", json!({})).await;
    assert_eq!(s["ok"], true, "the server still answers: {s}");
    assert_eq!(freerouting_processes(), before, "the client's cancel ended Freerouting");
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 20.0a: a part's zip as a vendor site gives it (KiCad, Altium, and 3D folders) imported:
/// its KiCad symbol, footprint, and STEP model taken; a legacy (KiCad 5) symbol library upgraded;
/// a zip with two footprints refused until one is named; a zip with no KiCad files refused.
#[tokio::test]
async fn live_part_imported_from_a_vendor_zip() {
    use std::io::Write;
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-libzip-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let make_zip = |name: &str, entries: &[(&str, String)]| -> std::path::PathBuf {
        let p = dir.join(name);
        let mut w = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
        for (n, text) in entries {
            w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        p
    };
    let step = "ISO-10303-21;\nHEADER;\nENDSEC;\nDATA;\nENDSEC;\nEND-ISO-10303-21;\n".to_owned();
    let vendor = make_zip(
        "TV-LDO33.zip",
        &[
            ("TV-LDO33/KiCad/TV-LDO33.kicad_sym", part_fixture("tv-ldo33.kicad_sym")),
            (
                "TV-LDO33/KiCad/SOT95P280X110-5N.kicad_mod",
                part_fixture("tv-ldo33.kicad_mod"),
            ),
            ("TV-LDO33/Altium/TV-LDO33.SchLib", "not kicad".into()),
            ("TV-LDO33/3D/SOT95P280X110-5N.stp", step.clone()),
            ("TV-LDO33/How-to-import.htm", "<html></html>".into()),
        ],
    );
    let legacy = make_zip(
        "TV-LDO33-LEGACY.zip",
        &[
            ("KiCad/TV-LDO33-LEGACY.lib", part_fixture("tv-ldo33-legacy.lib")),
            (
                "KiCad/TV-LDO33-LEGACY.dcm",
                "EESchema-DOCLIB  Version 2.0\n#End Doc Library\n".into(),
            ),
            ("KiCad/SOT95P280X110-5N.kicad_mod", part_fixture("tv-ldo33.kicad_mod")),
        ],
    );
    let two = make_zip(
        "two.zip",
        &[
            ("a/TV-LDO33.kicad_sym", part_fixture("tv-ldo33.kicad_sym")),
            ("a/SOT95P280X110-5N.kicad_mod", part_fixture("tv-ldo33.kicad_mod")),
            ("a/OTHER.kicad_mod", part_fixture("tv-broken.kicad_mod")),
        ],
    );
    let none = make_zip("none.zip", &[("Altium/x.SchLib", "b".into())]);

    let project = dir.join("gadget.kicad_pro");
    let mut mcp = Mcp::start().await;
    let refused = mcp
        .call(
            "lib_import_plan",
            json!({ "project_path": project, "parts": [{ "mpn": "X", "zip_path": none }] }),
        )
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    let refused = mcp
        .call(
            "lib_import_plan",
            json!({ "project_path": project, "parts": [{ "mpn": "TV-LDO33", "zip_path": two }] }),
        )
        .await;
    println!("ZIP two footprints: {}", refused["error"]["message"]);
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]["message"].as_str().unwrap().contains("zip_footprint"),
        "{refused}"
    );
    let chosen = mcp
        .call(
            "lib_import_plan",
            json!({ "project_path": project, "parts": [{ "mpn": "TV-LDO33", "zip_path": two, "zip_footprint": "SOT95" }] }),
        )
        .await;
    assert_eq!(chosen["result"]["can_apply"], true, "{chosen}");

    let plan = mcp
        .call(
            "lib_import_plan",
            json!({ "project_path": project, "parts": [
                { "mpn": "TV-LDO33", "zip_path": vendor, "manufacturer": "Thingsvu Test Parts" },
                { "mpn": "TV-LDO33-LEGACY", "zip_path": legacy } ] }),
        )
        .await;
    println!("ZIP picks {}", plan["result"]["zips"]);
    println!("ZIP same footprint twice: {}", plan["error"]["message"]);
    assert_eq!(plan["ok"], false, "two parts bring the same footprint name: {plan}");
    let plan = mcp
        .call(
            "lib_import_plan",
            json!({ "project_path": project, "parts": [
                { "mpn": "TV-LDO33", "zip_path": vendor, "manufacturer": "Thingsvu Test Parts" },
                { "mpn": "TV-LDO33-LEGACY", "zip_path": legacy, "footprint_name": "SOT95P280X110-5N-L", "height_mm": 1.1 } ] }),
        )
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let zips = &plan["result"]["zips"];
    assert_eq!(zips[0]["from_zip"]["symbol"], "TV-LDO33/KiCad/TV-LDO33.kicad_sym");
    assert_eq!(zips[0]["from_zip"]["model"], "TV-LDO33/3D/SOT95P280X110-5N.stp");
    assert_eq!(zips[1]["from_zip"]["symbol"], "KiCad/TV-LDO33-LEGACY.lib");
    let parts = plan["result"]["plan"]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["model"]["kind"], "file", "{plan}");
    assert_eq!(parts[1]["model"]["kind"], "placeholder", "{plan}");
    let applied = mcp
        .call(
            "lib_apply_plan",
            json!({ "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": format!("lib-zip-{}", std::process::id()) }),
        )
        .await;
    println!("ZIP applied {}", applied["result"]);
    assert_eq!(applied["ok"], true, "{applied}");
    let lib = dir.join("libraries");
    let symbols = std::fs::read_to_string(lib.join("thingsvu.kicad_sym")).unwrap();
    assert!(
        symbols.contains("\"TV-LDO33\"") && symbols.contains("\"TV-LDO33-LEGACY\""),
        "{symbols}"
    );
    assert!(lib.join("thingsvu.3dshapes").read_dir().unwrap().any(|e| e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .ends_with(".stp")));
}

/// The regulator board with a USB pair added (the pair board's two connectors, renamed J10 and
/// J11, on /USB_D+ and /USB_D-), below where the regulator's parts are placed.
fn intent_fixture(name: &str) -> std::path::PathBuf {
    let pcb = board_fixture(name, false);
    let pair = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/pair-board/pair.kicad_pcb"),
    )
    .unwrap()
    .replace("\r\n", "\n");
    let mut blocks = Vec::new();
    let mut at = 0;
    while let Some(i) = pair[at..].find("\t(footprint ") {
        let start = at + i;
        let (mut depth, mut end) = (0i32, start);
        for (k, c) in pair[start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + k + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        blocks.push(pair[start..end].to_owned());
        at = end;
    }
    assert_eq!(blocks.len(), 2);
    let moved: Vec<String> = blocks
        .iter()
        .map(|b| {
            b.replace("(at 105 110)", "(at 104 118)")
                .replace("(at 125 115)", "(at 150 118)")
                .replace("\"J1\"", "\"J10\"")
                .replace("\"J2\"", "\"J11\"")
                .replace("\"/D+\"", "\"/USB_D+\"")
                .replace("\"/D-\"", "\"/USB_D-\"")
        })
        .collect();
    let board = std::fs::read_to_string(&pcb).unwrap().replace("\r\n", "\n");
    let last = board.rfind(')').unwrap();
    let text = format!("{}{}\n{}", &board[..last], moved.join("\n"), &board[last..]);
    std::fs::write(&pcb, text).unwrap();
    pcb
}

/// Phase 20 exit criteria: on a four-layer board with a 2 A rail, a 50 Ω signal, and a 90 Ω USB
/// pair, one intent plan gives widths per layer and custom rules that DRC reads; routing by intent
/// is refused until the pair is routed and locked, then routes the rest (the rail at its width on
/// the outer layers); pcb_review has no intent findings; a stackup change makes the derived rules
/// stale, and planning the intent again fixes them. Needs Freerouting.
#[tokio::test]
async fn live_routing_by_intent() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") || !freerouting_configured() {
        eprintln!("skipped: set KICAD_LIVE=1 and set up Freerouting");
        return;
    }
    let pcb = intent_fixture("intent");
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-intent-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "keep": ["J10", "J11"], "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(place["ok"], true, "{place}");
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 56, "height_mm": 44, "origin": { "x_mm": 100, "y_mm": 80 }, "replace": true }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline2")).await["result"]["verified"],
        true
    );
    mcp.call("pcb_save", json!({ "session_id": id })).await;
    let stackup = mcp
        .call(
            "pcb_stackup_plan",
            json!({ "session_id": id, "preset": "four_layer_1_6" }),
        )
        .await;
    let applied = apply_board(&mut mcp, &id, &stackup, &key("stackup")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // No intent yet.
    let none = mcp.call("pcb_intent", json!({ "session_id": id })).await;
    assert_eq!(none["result"]["intent"], json!([]), "{none}");
    let refused = mcp
        .call("pcb_autoroute_plan", json!({ "session_id": id, "by_intent": true }))
        .await;
    assert_eq!(refused["ok"], false, "{refused}");
    // Refusals: a pair with one side, a net in two intents, a value of another kind.
    for bad in [
        json!([{ "class": "USB", "kind": "diff_pair", "nets": ["/USB_D+"], "zdiff_ohm": 90 }]),
        json!([{ "class": "A", "kind": "power", "nets": ["+5V"], "amps": 1 }, { "class": "B", "kind": "power", "nets": ["+5V"], "amps": 1 }]),
        json!([{ "class": "A", "kind": "power", "nets": ["+5V"], "amps": 1, "z0_ohm": 50 }]),
    ] {
        let r = mcp
            .call("pcb_intent_plan", json!({ "session_id": id, "classes": bad }))
            .await;
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }

    // One intent plan.
    let plan = mcp
        .call(
            "pcb_intent_plan",
            json!({ "session_id": id, "classes": [
                { "class": "Power", "kind": "power", "nets": ["+5V"], "amps": 2 },
                { "class": "RF", "kind": "impedance", "nets": ["Net-(D2-A)"], "z0_ohm": 50 },
                { "class": "USB", "kind": "diff_pair", "patterns": ["/USB_D*"], "zdiff_ohm": 90, "max_skew_mm": 0.15, "max_uncoupled_mm": 6 } ] }),
        )
        .await;
    println!("INTENT derived {}", plan["result"]["derived"]);
    println!(
        "INTENT rule changes {}",
        plan["result"]["rule_changes"].as_array().map(|a| a.len()).unwrap_or(0)
    );
    assert_eq!(plan["ok"], true, "{plan}");
    let derived = plan["result"]["derived"].as_array().unwrap();
    assert_eq!(
        derived[0]["layers"].as_array().unwrap().len(),
        4,
        "a width per layer: {plan}"
    );
    assert!(derived[0]["layers"][0]["formula"]
        .as_str()
        .unwrap()
        .contains("IPC-2221"));
    let usb_w = derived[2]["layers"][0]["width_mm"].as_f64().unwrap();
    let applied = apply_board(&mut mcp, &id, &plan, &key("intent")).await;
    println!(
        "INTENT applied verified {} problems {}",
        applied["result"]["verified"], applied["result"]["problems"]
    );
    assert_eq!(applied["result"]["kind"], "intent", "{applied}");
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    assert!(pcb.parent().unwrap().join(".thingsvu/intent.json").is_file());
    let rules = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    let names = rules["result"]["custom_rules"].to_string();
    assert!(
        names.contains("thingsvu:Power:width:In1.Cu") && names.contains("thingsvu:USB:skew"),
        "{names}"
    );
    let inner = rules["result"]["custom_rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "thingsvu:Power:width:In1.Cu")
        .unwrap()
        .clone();
    println!("INTENT inner rule {inner}");
    assert_eq!(inner["layer"], "In1.Cu", "KiCad keeps a rule's layer: {inner}");

    let intent = mcp.call("pcb_intent", json!({ "session_id": id })).await;
    println!(
        "INTENT read stale {} pairs {}",
        intent["result"]["stale"], intent["result"]["pairs"]
    );
    assert_eq!(intent["result"]["stale"], json!([]), "{intent}");
    assert_eq!(intent["result"]["pairs"][0]["routed"], false);

    // Routing by intent waits for the pair.
    let refused = mcp
        .call("pcb_autoroute_plan", json!({ "session_id": id, "by_intent": true }))
        .await;
    println!("INTENT refused {}", refused["error"]["message"]);
    assert_eq!(refused["ok"], false, "{refused}");
    assert!(
        refused["error"]["message"].as_str().unwrap().contains("/USB_D"),
        "{refused}"
    );
    let pair = mcp
        .call(
            "pcb_diff_pair_plan",
            json!({ "session_id": id, "pair": "/USB_D", "start": ["J10.1", "J10.2"], "end": ["J11.1", "J11.2"],
                    "waypoints": [{ "x_mm": 110, "y_mm": 118 }, { "x_mm": 144, "y_mm": 118 }], "locked": true }),
        )
        .await;
    println!(
        "INTENT pair width {} gap {}",
        pair["result"]["width_mm"], pair["result"]["gap_mm"]
    );
    assert_eq!(pair["ok"], true, "{pair}");
    assert!(
        (pair["result"]["width_mm"].as_f64().unwrap() - usb_w).abs() < 0.002,
        "the class width from intent: {pair}"
    );
    let applied = apply_board(&mut mcp, &id, &pair, &key("pair")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let routed = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "by_intent": true, "passes": 30, "time_limit_s": 240 }),
        )
        .await;
    println!("INTENT by intent {}", routed["result"]["by_intent"]);
    assert_eq!(routed["ok"], true, "{routed}");
    assert!(
        routed["result"]["routes"]["left_alone"].to_string().contains("/USB_D+"),
        "{routed}"
    );
    let applied = apply_board(&mut mcp, &id, &routed, &key("route")).await;
    println!(
        "INTENT routed: verified {} drc {}",
        applied["result"]["verified"], applied["result"]["drc"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // The rail at its width, on the outer layers only.
    let tracks = mcp
        .call("pcb_list_tracks", json!({ "session_id": id, "net": "+5V" }))
        .await;
    let rail: Vec<&Value> = tracks["result"]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["net"] == "+5V")
        .collect();
    println!("INTENT rail tracks {}", rail.len());
    assert!(!rail.is_empty(), "{tracks}");
    for t in &rail {
        assert!(t["width"].as_f64().unwrap() >= 0.78, "{t}");
        assert!(t["layer"] == "F.Cu" || t["layer"] == "B.Cu", "{t}");
    }
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let issues: Vec<&Value> = review["result"]["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["code"].as_str().unwrap_or_default().starts_with("INTENT_"))
        .collect();
    println!("INTENT review findings {issues:?}");
    println!("INTENT review drc {}", review["result"]["drc"]["by_type"]);
    assert_eq!(review["result"]["layout_checks"]["intent_checked"], true, "{review}");
    assert!(issues.is_empty(), "no intent findings: {issues:?}");

    // A thinner top dielectric: the impedance and pair widths go stale.
    mcp.call("pcb_save", json!({ "session_id": id })).await;
    let stackup = mcp
        .call(
            "pcb_stackup_plan",
            json!({ "session_id": id, "dielectrics": [{ "index": 0, "thickness_mm": 0.15 }] }),
        )
        .await;
    let applied = apply_board(&mut mcp, &id, &stackup, &key("thinner")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let intent = mcp.call("pcb_intent", json!({ "session_id": id })).await;
    println!("INTENT stale after the stackup change {}", intent["result"]["stale"]);
    let stale = intent["result"]["stale"].to_string();
    assert!(
        stale.contains("RF") && stale.contains("USB") && stale.contains("stackup"),
        "{intent}"
    );
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    assert!(
        review["result"]["issues"].to_string().contains("INTENT_STALE"),
        "{review}"
    );
    let again = mcp.call("pcb_intent_plan", json!({ "session_id": id })).await;
    assert_eq!(again["ok"], true, "{again}");
    let applied = apply_board(&mut mcp, &id, &again, &key("again")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let intent = mcp.call("pcb_intent", json!({ "session_id": id })).await;
    assert_eq!(intent["result"]["stale"], json!([]), "fixed: {intent}");
    // DRC reads the derived rules: the rail made narrower on the outer layers breaks its width rule
    // there, and nothing else (the inner layers' wider rule stays on the inner layers).
    let narrow = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "select": { "nets": ["+5V"] }, "action": "set_width", "width_mm": 0.5 }),
        )
        .await;
    assert_eq!(narrow["ok"], true, "{narrow}");
    let applied = apply_board(&mut mcp, &id, &narrow, &key("narrow")).await;
    let drc = mcp
        .call("pcb_run_drc", json!({ "session_id": id, "types": ["track_width"] }))
        .await;
    println!("INTENT narrow rail DRC {}", drc["result"]["by_type"]);
    let new = applied["result"]["drc"]["new_violations"].to_string();
    println!(
        "INTENT narrow rail apply {} verified {}",
        applied["result"]["drc"]["new_violations_total"], applied["result"]["verified"]
    );
    assert!(
        new.contains("thingsvu:Power:width:"),
        "the rail breaks its layer's rule, so the change is refused: {applied}"
    );
    assert!(
        !new.contains(":width:In"),
        "the inner layers' rule stays inside: {applied}"
    );
    let violations = drc["result"]["violations"].as_array().unwrap();
    // The pair, routed for the old stackup, breaks the new pair rule: it is routed again for the new one.
    assert!(
        violations.iter().any(|v| v["description"]
            .as_str()
            .unwrap_or_default()
            .contains("thingsvu:USB:pair:")),
        "{drc}"
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// The tracks of a net as (id, length mm, width mm, layer), from pcb_list_tracks.
async fn net_tracks(mcp: &mut Mcp, id: &Value, net: &str) -> Vec<(String, f64, f64, String)> {
    let listed = mcp
        .call(
            "pcb_list_tracks",
            json!({ "session_id": id, "net": net, "limit": 1000 }),
        )
        .await;
    listed["result"]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let (a, b) = (&t["from"], &t["to"]);
            let l = (b["x"].as_f64().unwrap() - a["x"].as_f64().unwrap())
                .hypot(b["y"].as_f64().unwrap() - a["y"].as_f64().unwrap());
            (
                t["id"].as_str().unwrap().to_owned(),
                l,
                t["width"].as_f64().unwrap(),
                t["layer"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// A route from `from` to the first of `to` that routes on F.Cu without a via, applied. Returns
/// the pad reached and the new tracks.
async fn route_one(
    mcp: &mut Mcp,
    id: &Value,
    net: &str,
    from: &str,
    to: &[&str],
    width: f64,
    key: &str,
) -> Option<(String, Vec<(String, f64, f64, String)>)> {
    let before: Vec<String> = net_tracks(mcp, id, net).await.into_iter().map(|t| t.0).collect();
    for pad in to {
        let plan = mcp
            .call(
                "pcb_route_plan",
                json!({ "session_id": id, "routes": [{ "points": [{ "pad": from }, { "pad": pad }], "layer": "F.Cu", "width_mm": width }] }),
            )
            .await;
        if plan["ok"] != true || plan["result"]["measured"]["routes"][0]["vias"] != 0 {
            println!("ESTIMATE no simple route {from} to {pad}: {}", plan["error"]["message"]);
            continue;
        }
        let applied = apply_board(mcp, id, &plan, &format!("{key}-{pad}")).await;
        assert_eq!(applied["ok"], true, "{applied}");
        let new: Vec<_> = net_tracks(mcp, id, net)
            .await
            .into_iter()
            .filter(|t| !before.contains(&t.0))
            .collect();
        return Some((pad.to_string(), new));
    }
    None
}

/// The worst drop of a rail in a pcb_estimate result, mV.
fn rail_drop(est: &Value, net: &str) -> f64 {
    est["result"]["rails"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["net"] == net)
        .unwrap_or_else(|| panic!("no {net}: {est}"))["worst"]["drop_mv"]
        .as_f64()
        .unwrap()
}

/// Copper resistance by hand: 1.724e-8 ohm m at 20 C, +0.393% per C, at 25 C, 35 um copper.
fn hand_ohms(tracks: &[(String, f64, f64, String)]) -> f64 {
    let rho = 1.724e-8 * (1.0 + 0.00393 * 5.0);
    tracks
        .iter()
        .map(|(_, l, w, _)| rho * (l * 1e-3) / (w * 1e-3 * 0.035e-3))
        .sum()
}

/// Phase 21 exit criteria: on the regulator board, pcb_estimate gives each power rail's drop to
/// each load and its hottest track, within 5% of a hand calculation; a narrowed track is reported
/// too hot and too lossy; a controlled net's routed impedance is listed with its step.
#[tokio::test]
async fn live_estimates() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("estimate", false);
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-estimate-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // Nothing routed, no intent: nothing to estimate; a rail with no current is refused.
    let empty = mcp.call("pcb_estimate", json!({ "session_id": id })).await;
    assert_eq!(empty["ok"], true, "{empty}");
    assert_eq!(empty["result"]["rails"], json!([]));
    let refused = mcp
        .call(
            "pcb_estimate",
            json!({ "session_id": id, "rails": [{ "net": "+3V3", "source": "U1.2" }] }),
        )
        .await;
    assert_eq!(refused["ok"], false, "{refused}");

    // +3V3: the regulator's output to one load, then on to a second (a chain); +5V: one load.
    let w = 0.3;
    let (l1, r1) = route_one(
        &mut mcp,
        &id,
        "+3V3",
        "U1.2",
        &["C3.1", "C4.1", "C5.1", "R3.1"],
        w,
        &key("a"),
    )
    .await
    .expect("a simple route for +3V3");
    let rest: Vec<&str> = ["C3.1", "C4.1", "C5.1", "R3.1"]
        .into_iter()
        .filter(|p| *p != l1)
        .collect();
    let (l2, r2) = route_one(&mut mcp, &id, "+3V3", &l1, &rest, w, &key("b"))
        .await
        .expect("a second simple route for +3V3");
    let (l5, r5) = route_one(&mut mcp, &id, "+5V", "D1.1", &["U1.3", "C1.1", "C2.1"], 0.5, &key("c"))
        .await
        .expect("a simple route for +5V");
    println!("ESTIMATE routed +3V3 U1.2-{l1}-{l2}, +5V D1.1-{l5}");

    // The intent: +3V3 at 0.5 A to its two loads; +5V at 0.6 A.
    let plan = mcp
        .call(
            "pcb_intent_plan",
            json!({ "session_id": id, "classes": [
                { "class": "P3V3", "kind": "power", "nets": ["+3V3"], "amps": 0.5, "source": "U1.2", "loads": [l1, l2], "max_drop_mv": 50 },
                { "class": "P5V", "kind": "power", "nets": ["+5V"], "amps": 0.6, "source": "D1.1", "loads": [l5] } ] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("intent")).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    let est = mcp
        .call("pcb_estimate", json!({ "session_id": id, "all_elements": true }))
        .await;
    println!("ESTIMATE {}", est["result"]);
    assert_eq!(est["ok"], true, "{est}");
    let rail = |net: &str| {
        est["result"]["rails"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["net"] == net)
            .unwrap_or_else(|| panic!("no {net}: {est}"))
            .clone()
    };
    let drop = |r: &Value, pad: &str| {
        r["loads"].as_array().unwrap().iter().find(|l| l["pad"] == pad).unwrap()["drop_mv"]
            .as_f64()
            .unwrap()
    };
    let within = |got: f64, hand: f64| (got - hand).abs() <= hand * 0.05;
    // By hand: 0.25 A to each +3V3 load; the first route carries both.
    let (ra, rb) = (hand_ohms(&r1), hand_ohms(&r2));
    let p3 = rail("+3V3");
    assert_eq!(p3["method"], "nodal");
    let (h1, h2) = (0.5 * ra * 1e3, (0.5 * ra + 0.25 * rb) * 1e3);
    println!(
        "ESTIMATE +3V3 {l1}: {} mV (hand {h1:.3}), {l2}: {} mV (hand {h2:.3})",
        drop(&p3, &l1),
        drop(&p3, &l2)
    );
    assert!(within(drop(&p3, &l1), h1), "{p3}");
    assert!(within(drop(&p3, &l2), h2), "{p3}");
    assert_eq!(p3["worst"]["pad"], l2.as_str());
    let p5 = rail("+5V");
    let h5 = 0.6 * hand_ohms(&r5) * 1e3;
    println!("ESTIMATE +5V {l5}: {} mV (hand {h5:.3})", drop(&p5, &l5));
    assert!(within(drop(&p5, &l5), h5), "{p5}");
    // The hottest: a track of the first +3V3 route (it carries 0.5 A); IPC-2221 by hand.
    let hot = &p3["hottest"];
    assert!(r1.iter().any(|t| t.0 == hot["id"].as_str().unwrap()), "{p3}");
    let area_mil2 = (w / 0.0254) * (0.035 / 0.0254);
    let rise = (0.5 / (0.048 * area_mil2.powf(0.725))).powf(1.0 / 0.44);
    assert!(within(hot["rise_c"].as_f64().unwrap(), rise), "{hot} vs {rise}");
    assert_eq!(est["result"]["findings"], json!([]), "{est}");
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    println!("ESTIMATE review {}", review["result"]["estimates"]);
    assert_eq!(
        review["result"]["estimates"]["rails"].as_array().unwrap().len(),
        2,
        "{review}"
    );

    // Narrow the first +3V3 route to the board's narrowest (0.2 mm) and draw 1.5 A: too hot,
    // and the drop over a limit the 0.3 mm route met.
    let before = mcp
        .call(
            "pcb_estimate",
            json!({ "session_id": id, "rails": [{ "net": "+3V3", "amps": 1.5 }] }),
        )
        .await;
    let limit = rail_drop(&before, "+3V3") * 1.25;
    let narrow = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "select": { "ids": r1.iter().map(|t| t.0.clone()).collect::<Vec<_>>() }, "action": "set_width", "width_mm": 0.2 }),
        )
        .await;
    assert_eq!(narrow["ok"], true, "{narrow}");
    let applied = apply_board(&mut mcp, &id, &narrow, &key("narrow")).await;
    println!("ESTIMATE narrow applied {}", applied["result"]);
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let est = mcp
        .call(
            "pcb_estimate",
            json!({ "session_id": id, "rails": [{ "net": "+3V3", "amps": 1.5, "max_drop_mv": limit }] }),
        )
        .await;
    assert!(rail_drop(&est, "+3V3") > limit, "{est}");
    println!("ESTIMATE narrowed {}", est["result"]["findings"]);
    let codes = est["result"]["findings"].to_string();
    assert!(codes.contains("TRACK_HOT") && codes.contains("DROP_TOO_HIGH"), "{est}");
    // pcb_review's estimate (the intent's 0.5 A) sees the narrower track run warmer.
    let rise_was = review["result"]["estimates"]["rails"][0]["hottest_rise_c"]
        .as_f64()
        .unwrap();
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rails = review["result"]["estimates"]["rails"].as_array().unwrap();
    let p3 = rails.iter().find(|r| r["net"] == "+3V3").unwrap();
    assert!(
        p3["hottest_rise_c"].as_f64().unwrap() > rise_was * 1.5,
        "{p3} vs {rise_was}"
    );

    // A 50 ohm net routed at 0.5 mm, then its longest track necked to 0.25 mm: its impedance per
    // width (both far from 50 ohm on this 1.6 mm board), and the step between them.
    let net = "Net-(D2-A)";
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let ends: Vec<String> = nets["result"]["nets"][net]["pads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_owned())
        .collect();
    let refs: Vec<&str> = ends.iter().map(String::as_str).collect();
    let (_, rz) = route_one(&mut mcp, &id, net, refs[0], &refs[1..], 0.5, &key("z"))
        .await
        .expect("a simple route for the 50 ohm net");
    println!("ESTIMATE the 50 ohm route has {} track(s)", rz.len());
    // Made two tracks through its midpoint, so one can be necked.
    let listed = mcp
        .call("pcb_list_tracks", json!({ "session_id": id, "net": net }))
        .await;
    let t = &listed["result"]["tracks"][0];
    let mid = |k: &str| (t["from"][k].as_f64().unwrap() + t["to"][k].as_f64().unwrap()) / 2.0;
    let (mx, my) = (mid("x"), mid("y"));
    let rip = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "select": { "nets": [net] }, "action": "delete" }),
        )
        .await;
    assert_eq!(apply_board(&mut mcp, &id, &rip, &key("rip")).await["ok"], true);
    let two = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": [{ "net": net, "width_mm": 0.5, "points": [
                { "pad": refs[0], "layer": "F.Cu" }, { "x_mm": mx, "y_mm": my, "layer": "F.Cu" }, { "pad": refs[1] } ] }] }),
        )
        .await;
    assert_eq!(two["ok"], true, "{two}");
    assert_eq!(apply_board(&mut mcp, &id, &two, &key("two")).await["ok"], true);
    let rz = net_tracks(&mut mcp, &id, net).await;
    assert_eq!(rz.len(), 2, "{rz:?}");
    let longest = rz[0].0.clone();
    let neck = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "select": { "ids": [longest] }, "action": "set_width", "width_mm": 0.25 }),
        )
        .await;
    assert_eq!(apply_board(&mut mcp, &id, &neck, &key("zn")).await["ok"], true);
    let plan = mcp
        .call(
            "pcb_intent_plan",
            json!({ "session_id": id, "classes": [{ "class": "RF", "kind": "impedance", "nets": [net], "z0_ohm": 50 }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &plan, &key("rf")).await["result"]["verified"],
        true
    );
    let est = mcp
        .call("pcb_estimate", json!({ "session_id": id, "nets": [net] }))
        .await;
    println!("ESTIMATE impedance {}", est["result"]["impedance"]);
    let z = &est["result"]["impedance"][0];
    assert_eq!(z["net"], net, "{est}");
    assert!(!z["runs"].as_array().unwrap().is_empty(), "{est}");
    assert_eq!(z["runs"].as_array().unwrap().len(), 2, "{est}");
    let step = &z["steps"][0];
    assert_eq!(step["kind"], "width", "{est}");
    assert!((step["x_mm"].as_f64().unwrap() - mx).abs() < 0.01, "{step}");
    assert!(
        est["result"]["findings"].to_string().contains("IMPEDANCE_STEP"),
        "{est}"
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// The items of a readiness block's list (`blocking`, `needs_input`, `warnings`, `informs`).
fn readiness_items<'a>(r: &'a Value, list: &str) -> Vec<&'a Value> {
    r[list].as_array().map(|a| a.iter().collect()).unwrap_or_default()
}

fn has_code(r: &Value, list: &str, code: &str) -> bool {
    readiness_items(r, list).iter().any(|i| i["code"] == code)
}

/// Phase 22 exit criteria on the regulator board (G1, G2, G4, G5): blocked while unrouted, with the
/// routing stage, the codes, and the tool to use; a repair plan fixes silkscreen on pads and stale
/// intent, and the review afterwards marks them fixed; routed, its warnings are listed (candidate)
/// and accepted with reasons (ready); a 6.3 V capacitor on +5V is RATING_LOW; a footprint the
/// library symbol names is put back by sch_repair_plan; the journal holds every apply with its
/// checks, assumptions, and DRC before and after.
#[tokio::test]
async fn live_readiness_repair_and_journal() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") || !freerouting_configured() {
        eprintln!("skipped: set KICAD_LIVE=1 and configure Freerouting");
        return;
    }
    let pcb = board_fixture("ready", false);
    let dir = pcb.parent().unwrap().to_path_buf();
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("ready-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );
    let place = mcp
        .call(
            "pcb_place_plan",
            json!({ "session_id": id, "edge": [{ "reference": "J1", "edge": "left" }] }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &place, &key("place")).await["result"]["verified"],
        true
    );

    // 1. Unrouted: blocked, at the routing stage, with the tool to use.
    let ready = mcp.call("design_readiness", json!({ "board_session_id": id })).await;
    assert_eq!(ready["ok"], true, "{ready}");
    let r = &ready["result"];
    println!("READY unrouted verdict {} next {}", r["verdict"], r["next"]);
    assert_eq!(r["verdict"], "blocked", "{r}");
    let unrouted = readiness_items(r, "blocking")
        .into_iter()
        .find(|i| i["code"] == "drc:unconnected_items")
        .cloned()
        .unwrap_or_else(|| panic!("unrouted connections block: {r}"));
    assert_eq!(unrouted["stage"], "routing");
    assert_eq!(unrouted["retry"], "after_fix");
    assert!(
        unrouted["fix"].as_str().unwrap().contains("pcb_autoroute_plan"),
        "{unrouted}"
    );
    assert!(r["next"][0].as_str().unwrap().contains("pcb_autoroute_plan"), "{r}");
    let routing = r["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stage"] == "routing")
        .unwrap();
    assert_eq!(routing["verdict"], "blocked");
    // The schematic was not given, and the verdict says so.
    assert!(
        r["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "sch_review" && c["ran"] == false),
        "{r}"
    );
    assert!(r["note"].as_str().unwrap().contains("not a guarantee"), "{r}");

    // 2. Intent, then its class changed by hand: stale.
    let intent = mcp
        .call(
            "pcb_intent_plan",
            json!({ "session_id": id, "classes": [{ "class": "P5V", "kind": "power", "nets": ["+5V"], "amps": 0.5 }] }),
        )
        .await;
    assert_eq!(intent["ok"], true, "{intent}");
    assert!(intent["result"]["assumed"].is_array(), "{intent}");
    assert_eq!(apply_board(&mut mcp, &id, &intent, &key("intent")).await["ok"], true);
    let by_hand = mcp
        .call(
            "pcb_rules_plan",
            json!({ "session_id": id, "net_classes": [{ "name": "P5V", "track_width_mm": 0.15 }] }),
        )
        .await;
    assert_eq!(apply_board(&mut mcp, &id, &by_hand, &key("by-hand")).await["ok"], true);
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rd = &review["result"]["readiness"];
    assert!(has_code(rd, "warnings", "INTENT_STALE"), "{rd}");
    let silk_before: Vec<String> = readiness_items(rd, "warnings")
        .iter()
        .chain(readiness_items(rd, "blocking").iter())
        .filter_map(|i| i["code"].as_str())
        .filter(|c| c.starts_with("drc:silk_"))
        .map(str::to_owned)
        .collect();
    println!("READY silk before {silk_before:?}");

    // 3. The repair plan: silkscreen and the stale intent, applied as one plan, then checked.
    let repair = mcp
        .call("pcb_repair_plan", json!({ "session_id": id, "rounds": 2 }))
        .await;
    assert_eq!(repair["ok"], true, "{repair}");
    let tools: Vec<&str> = repair["result"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["tool"].as_str())
        .collect();
    println!(
        "READY repair steps {tools:?} not automatic {}",
        repair["result"]["not_automatic"].as_array().unwrap().len()
    );
    assert!(tools.contains(&"pcb_intent_plan"), "{repair}");
    if !silk_before.is_empty() {
        assert!(tools.contains(&"pcb_silk_tidy_plan"), "{repair}");
    }
    assert!(
        repair["result"]["not_automatic"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["finding"] == "drc:unconnected_items"),
        "routing is not a repair: {repair}"
    );
    let repaired = apply_board(&mut mcp, &id, &repair, &key("repair")).await;
    println!(
        "READY repaired fixed {} remaining {} new {} outcomes {}",
        repaired["result"]["fixed"],
        repaired["result"]["remaining"],
        repaired["result"]["new"],
        repaired["result"]["outcomes"]
    );
    assert_eq!(repaired["ok"], true, "{repaired}");
    let outcome = |code: &str| -> Vec<String> {
        repaired["result"]["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["code"] == code)
            .map(|o| o["result"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(outcome("INTENT_STALE"), vec!["fixed"], "{repaired}");
    if silk_before.iter().any(|c| c == "drc:silk_over_copper") {
        assert_eq!(
            outcome("drc:silk_over_copper"),
            vec!["fixed"],
            "silkscreen on pads: {repaired}"
        );
    }
    let again = apply_board(&mut mcp, &id, &repair, &key("repair-again")).await;
    assert_eq!(again["ok"], false, "a repair plan is applied once: {again}");

    // 4. Routed: no blocker left at the routing stage.
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "passes": 20, "time_limit_s": 180 }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let routed = apply_board(&mut mcp, &id, &plan, &key("route")).await;
    assert_eq!(routed["ok"], true, "{routed}");
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rd = review["result"]["readiness"].clone();
    println!(
        "READY routed verdict {} blocking {} warnings {}",
        rd["verdict"], rd["blocking"], rd["warnings"]
    );
    assert!(!has_code(&rd, "blocking", "drc:unconnected_items"), "{rd}");
    assert!(
        rd["checks"].as_array().unwrap().iter().all(|c| c["ran"] == true),
        "{rd}"
    );
    assert_eq!(rd["blocking"], json!([]), "routed and DRC-clean: {rd}");
    // A battery declared without protection: a warning, so a candidate.
    let declare = mcp
        .call(
            "pcb_intent_plan",
            json!({ "session_id": id, "declare": [{ "kind": "battery", "nets": ["+5V"], "protected": false, "volts": 5.0 }] }),
        )
        .await;
    assert_eq!(declare["ok"], true, "{declare}");
    assert_eq!(apply_board(&mut mcp, &id, &declare, &key("battery")).await["ok"], true);
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rd = review["result"]["readiness"].clone();
    println!("READY declared verdict {} warnings {}", rd["verdict"], rd["warnings"]);
    assert_eq!(rd["verdict"], "candidate", "its warnings remain: {rd}");
    assert!(has_code(&rd, "warnings", "BATTERY_UNPROTECTED"), "{rd}");

    // 5. Each warning accepted with a reason: ready, and the acceptances are listed.
    let blocked = mcp
        .call(
            "readiness_accept",
            json!({ "session_id": id, "code": "NO_OUTLINE", "reason": "test" }),
        )
        .await;
    assert_eq!(blocked["ok"], false, "a blocking finding cannot be accepted: {blocked}");
    for w in rd["warnings"].as_array().unwrap() {
        let objects: Vec<&str> = w["objects"]
            .as_array()
            .map(|o| o.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        let objects = if objects.is_empty() { vec![""] } else { objects };
        for o in objects {
            let accepted = mcp
                .call(
                    "readiness_accept",
                    json!({ "session_id": id, "code": w["code"], "object": o, "reason": "looked at for the test board: acceptable here", "by": "test" }),
                )
                .await;
            assert_eq!(accepted["ok"], true, "{accepted}");
        }
    }
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rd = &review["result"]["readiness"];
    println!(
        "READY accepted verdict {} accepted {}",
        rd["verdict"],
        rd["accepted"].as_array().unwrap().len()
    );
    assert_eq!(rd["verdict"], "ready", "{rd}");
    assert!(!rd["accepted"].as_array().unwrap().is_empty());
    assert!(dir.join(".thingsvu/accepted.json").is_file());

    // 6. The schematic: a 6.3 V capacitor on +5V, and U1's footprint cleared and put back.
    let sch = dir.join("regulator.kicad_sch");
    let s = mcp
        .call("session_open", json!({ "schematic_path": sch, "provider": "file" }))
        .await;
    assert_eq!(s["ok"], true, "{s}");
    let sid = s["result"]["session_id"].clone();
    let edit = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": sid, "edits": [
                { "reference": "C1", "fields": { "Value": "10u 6.3V" } },
                { "reference": "U1", "fields": { "Footprint": "" } } ] }),
        )
        .await;
    assert_eq!(
        apply_sch_plan(&mut mcp, &sid, &edit, &key("sch-edit")).await["ok"],
        true
    );
    let bom = mcp
        .call("bom_review", json!({ "session_id": sid, "record": true }))
        .await;
    let low = bom["result"]["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["code"] == "RATING_LOW" && i["references"][0] == "C1")
        .cloned()
        .unwrap_or_else(|| panic!("C1 is RATING_LOW: {}", bom["result"]["issues"]));
    println!("READY rating {}", low["message"]);
    assert!(low["message"].as_str().unwrap().contains("7.5 V"), "{low}");
    assert!(
        has_code(&bom["result"]["readiness"], "blocking", "MISSING_FOOTPRINT"),
        "{bom}"
    );
    let fix = mcp.call("sch_repair_plan", json!({ "session_id": sid })).await;
    assert_eq!(fix["ok"], true, "{fix}");
    println!("READY sch repair {}", fix["result"]["steps"]);
    let step = fix["result"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["tool"] == "sch_footprint_plan")
        .cloned()
        .unwrap_or_else(|| panic!("{fix}"));
    assert_eq!(step["arguments"]["assign"][0]["reference"], "U1", "{step}");
    assert!(
        step["arguments"]["assign"][0]["footprint"]
            .as_str()
            .unwrap()
            .contains("SOT-223"),
        "{step}"
    );
    let fixed = apply_sch_plan(&mut mcp, &sid, &fix, &key("sch-repair")).await;
    println!("READY sch repaired {}", fixed["result"]["outcomes"]);
    assert_eq!(fixed["ok"], true, "{fixed}");
    assert!(
        fixed["result"]["outcomes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["code"] == "MISSING_FOOTPRINT" && o["result"] == "fixed"),
        "{fixed}"
    );
    // A lookup's answer for a part with no record is recorded with its source.
    let looked = mcp
        .call(
            "sch_set_fields_plan",
            json!({ "session_id": sid, "source": "pcbparts", "edits": [{ "reference": "R3", "fields": { "LCSC": "C25804" } }] }),
        )
        .await;
    assert_eq!(
        apply_sch_plan(&mut mcp, &sid, &looked, &key("lookup")).await["ok"],
        true
    );
    let bom = mcp.call("bom_review", json!({ "session_id": sid })).await;
    let r3 = bom["result"]["identity"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["reference"] == "R3")
        .cloned()
        .unwrap_or_else(|| panic!("{bom}"));
    assert_eq!(r3["source"], "pcbparts:C25804", "{r3}");
    assert_eq!(r3["check"]["result"], "lookup", "{r3}");

    // 7. The whole design: one verdict, from three reviews.
    let all = mcp
        .call(
            "design_readiness",
            json!({ "session_id": sid, "board_session_id": id, "record": true }),
        )
        .await;
    assert_eq!(all["ok"], true, "{all}");
    println!(
        "READY design verdict {} reviews {} next {}",
        all["result"]["verdict"], all["result"]["reviews"], all["result"]["next"]
    );
    assert_eq!(all["result"]["reviews"].as_array().unwrap().len(), 3, "{all}");
    assert!(all["result"]["warnings"].to_string().contains("RATING_LOW"), "{all}");

    // 8. The journal: every apply, with its checks, assumptions, and DRC before and after.
    let journal = mcp
        .call("journal_list", json!({ "session_id": id, "limit": 200 }))
        .await;
    assert_eq!(journal["ok"], true, "{journal}");
    let entries = journal["result"]["entries"].as_array().unwrap();
    println!("READY journal {} entries", entries.len());
    let applies: Vec<&Value> = entries.iter().filter(|e| e["kind"] == "apply").collect();
    // outline, place, intent, rules, repair, route; sch edit, sch repair, lookup.
    assert!(applies.len() >= 9, "{journal}");
    assert!(
        applies
            .iter()
            .all(|e| e["files"].is_object() && e["provenance"]["kicad_version"].is_string()),
        "{journal}"
    );
    let repair_entry = applies
        .iter()
        .find(|e| e["plan_id"] == repair["result"]["plan_id"])
        .unwrap_or_else(|| panic!("the repair is in the journal: {journal}"));
    assert_eq!(repair_entry["tool"], "pcb_apply_plan");
    assert!(
        repair_entry["summary"].as_str().unwrap().contains("pcb_repair_plan"),
        "{repair_entry}"
    );
    let route_entry = applies
        .iter()
        .find(|e| e["plan_id"] == plan["result"]["plan_id"])
        .unwrap_or_else(|| panic!("the route is in the journal: {journal}"));
    assert!(route_entry["drc_before"]["errors"].is_u64(), "{route_entry}");
    assert_eq!(route_entry["drc_after"]["unrouted"], 0, "{route_entry}");
    assert!(
        applies
            .iter()
            .any(|e| e["assumed"].as_array().is_some_and(|a| !a.is_empty())),
        "a plan's assumptions are kept: {journal}"
    );
    assert!(entries.iter().any(|e| e["kind"] == "accept"), "{journal}");
    assert!(
        entries
            .iter()
            .any(|e| e["kind"] == "review" && e["tool"] == "design_readiness" && e["record"]["verdict"].is_string()),
        "{journal}"
    );
    let only = mcp
        .call("journal_list", json!({ "project_path": dir, "tool": "sch_apply_plan" }))
        .await;
    assert!(only["result"]["entries"].as_array().unwrap().len() >= 3, "{only}");
    let text = std::fs::read_to_string(dir.join(".thingsvu/journal.jsonl")).unwrap();
    assert!(
        !text.contains(&dir.display().to_string()),
        "paths are relative to the project"
    );
    mcp.call("session_close", json!({ "session_id": sid })).await;
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 22.3: a net named AC_L stops the safety stage at needs_input; a high_voltage intent (230 V
/// AC) gives IPC-2221's 2.5 mm as clearance and creepage rules that KiCad's DRC enforces, and the
/// hazard is declared.
#[tokio::test]
async fn live_mains_net_needs_input_until_declared() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("mains", false);
    let text = std::fs::read_to_string(&pcb).unwrap().replace("\"+5V\"", "\"AC_L\"");
    std::fs::write(&pcb, text).unwrap();
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("mains-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let outline = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 36, "height_mm": 28, "origin": { "x_mm": 100, "y_mm": 80 } }),
        )
        .await;
    assert_eq!(
        apply_board(&mut mcp, &id, &outline, &key("outline")).await["result"]["verified"],
        true
    );

    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rd = &review["result"]["readiness"];
    let hazard = readiness_items(rd, "needs_input")
        .into_iter()
        .find(|i| i["code"] == "HAZARD_UNDECLARED" && i["objects"][0] == "AC_L")
        .cloned()
        .unwrap_or_else(|| panic!("AC_L needs input: {rd}"));
    println!("MAINS hazard {}", hazard["message"]);
    assert_eq!(hazard["stage"], "safety");
    assert_eq!(hazard["retry"], "ask_user");
    let safety = rd["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["stage"] == "safety")
        .unwrap();
    assert_eq!(safety["verdict"], "needs_input", "{rd}");
    assert!(
        review["result"]["hazards"]["suspected"]
            .to_string()
            .contains("\"mains\""),
        "{review}"
    );
    // A hazard cannot be accepted away; it is declared.
    let accepted = mcp
        .call(
            "readiness_accept",
            json!({ "session_id": id, "code": "HAZARD_UNDECLARED", "object": "AC_L", "reason": "x" }),
        )
        .await;
    assert_eq!(accepted["ok"], false, "{accepted}");

    let plan = mcp
        .call(
            "pcb_intent_plan",
            json!({ "session_id": id, "classes": [{ "class": "MAINS", "kind": "high_voltage", "nets": ["AC_L"], "volts": 230, "ac": true }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let derived = &plan["result"]["derived"][0];
    println!("MAINS derived {derived}");
    assert_eq!(derived["class_values_mm"]["clearance"], 2.5, "{plan}");
    assert!(
        derived["layers"][0]["formula"].as_str().unwrap().contains("IPC-2221"),
        "{plan}"
    );
    let applied = apply_board(&mut mcp, &id, &plan, &key("intent")).await;
    assert_eq!(applied["ok"], true, "{applied}");
    let rules = mcp.call("pcb_rules", json!({ "session_id": id })).await.to_string();
    assert!(rules.contains("thingsvu:MAINS:clearance"), "{rules}");
    assert!(rules.contains("thingsvu:MAINS:creepage"), "{rules}");
    // KiCad's DRC enforces it: the regulator's parts sit closer than 2.5 mm to AC_L's pads.
    let count = |t: &str| applied["result"]["drc"]["by_type_after"][t].as_u64().unwrap_or(0);
    let before = |t: &str| applied["result"]["drc"]["by_type_before"][t].as_u64().unwrap_or(0);
    println!(
        "MAINS drc clearance {} -> {}, creepage {} -> {}",
        before("clearance"),
        count("clearance"),
        before("creepage"),
        count("creepage")
    );
    assert!(
        count("clearance") + count("creepage") > before("clearance") + before("creepage"),
        "{applied}"
    );
    let review = mcp.call("pcb_review", json!({ "session_id": id })).await;
    let rd = &review["result"]["readiness"];
    assert!(!rd.to_string().contains("HAZARD_UNDECLARED"), "{rd}");
    assert!(
        review["result"]["hazards"]["suspected"]
            .to_string()
            .contains("high_voltage class MAINS"),
        "{review}"
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 25 on a dense board: a pad tied to a plane in one call, a blocked route left out of a
/// batch, exact pad outlines, every net's tracks in one call, and an autoroute cut short by its
/// time limit whose plan can still be applied. Set THINGSVU_LIVE_BOARD to a routed `.kicad_pcb`
/// with GND planes; its folder is copied and the copy is used. Needs Freerouting for the last part.
#[tokio::test]
async fn live_dense_board_routing() {
    let board = std::env::var_os("THINGSVU_LIVE_BOARD").map(std::path::PathBuf::from);
    let (Ok("1"), Some(source)) = (std::env::var("KICAD_LIVE").as_deref(), board) else {
        eprintln!("skipped: set KICAD_LIVE=1 and THINGSVU_LIVE_BOARD");
        return;
    };
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(e.file_name());
            if e.path().is_dir() {
                copy(&e.path(), &target);
            } else if e.path().extension().is_none_or(|x| x != "lck") {
                std::fs::copy(e.path(), target).unwrap();
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-dense-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(source.parent().unwrap(), &dir);
    let pcb = dir.join(source.file_name().unwrap());
    let mut mcp = Mcp::start().await;
    let key = |n: &str| format!("pcb-dense-{n}-{}", std::process::id());
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    // R7: every net in one call.
    let all = mcp
        .call("pcb_list_tracks", json!({ "session_id": id, "summary_only": true }))
        .await;
    assert_eq!(all["ok"], true, "{all}");
    println!(
        "DENSE nets {} with loose ends {}",
        all["result"]["nets"], all["result"]["nets_with_loose_ends"]
    );
    for n in all["result"]["by_net"].as_array().unwrap() {
        if !n["loose_ends"].as_array().unwrap().is_empty() {
            println!("DENSE loose {n}");
        }
    }

    // R4: an SMD pad of GND tied to its plane, at the first place beside it that is clear.
    let nets = mcp.call("pcb_list_nets", json!({ "session_id": id })).await;
    let list = mcp
        .call("pcb_list_footprints", json!({ "session_id": id, "detail": "full" }))
        .await;
    let mut tie = None;
    let mut tried = 0;
    'search: for name in nets["result"]["nets"]["GND"]["pads"].as_array().unwrap() {
        let (reference, number) = name.as_str().unwrap().split_once('.').unwrap();
        let f = footprint(&list, reference);
        let Some(p) = f["detail"]["pads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["number"] == number && p["kind"] == "smd")
        else {
            continue;
        };
        let (x, y) = (p["at"]["x"].as_f64().unwrap(), p["at"]["y"].as_f64().unwrap());
        for (dx, dy) in [(1.5, 0.0), (-1.5, 0.0), (0.0, 1.5), (0.0, -1.5)] {
            let route = json!({
                "points": [{ "pad": name }, { "x_mm": x + dx, "y_mm": y + dy, "to_plane": "GND" }],
                "width_mm": 0.3, "via_diameter_mm": 0.5, "via_drill_mm": 0.3,
            });
            let plan = mcp
                .call("pcb_route_plan", json!({ "session_id": id, "routes": [route.clone()] }))
                .await;
            tried += 1;
            if plan["ok"] == true {
                tie = Some((route, plan));
                break 'search;
            }
            if tried >= 200 {
                break 'search;
            }
        }
    }
    let (route, plan) = tie.expect("a GND pad with room for a via beside it");
    println!("DENSE tie after {tried}: {}", plan["result"]["measured"]["routes"][0]);
    let shapes = plan["result"]["measured"]["pad_shapes"].as_str().unwrap();
    assert!(shapes.starts_with("exact outlines"), "{shapes}");
    println!("DENSE {shapes}");
    assert_eq!(plan["result"]["measured"]["routes"][0]["vias"], 1, "{plan}");
    assert!(
        !plan["result"]["measured"]["routes"][0]["planes"][0]["layers"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{plan}"
    );

    // R2: the same route in a batch with one between two far pads of another net, which other
    // copper blocks on a dense board.
    let mut blocked = None;
    for (name, net) in nets["result"]["nets"].as_object().unwrap() {
        let pads = net["pads"].as_array().unwrap();
        if name == "GND" || pads.len() < 2 {
            continue;
        }
        let other = json!({ "points": [{ "pad": pads[0] }, { "pad": pads[pads.len() - 1] }] });
        let one = mcp
            .call("pcb_route_plan", json!({ "session_id": id, "routes": [other.clone()] }))
            .await;
        if one["ok"] == false && one["error"]["message"].as_str().unwrap().contains("comes") {
            blocked = Some(other);
            break;
        }
    }
    let batch = [blocked.expect("a route something is in the way of"), route];
    let refused = mcp
        .call("pcb_route_plan", json!({ "session_id": id, "routes": batch }))
        .await;
    assert_eq!(refused["ok"], false, "the default refuses the batch: {refused}");
    let plan = mcp
        .call(
            "pcb_route_plan",
            json!({ "session_id": id, "routes": batch, "on_conflict": "skip" }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let left = &plan["result"]["refused"][0];
    println!("DENSE refused {left}");
    assert_eq!(left["route"], 1, "{plan}");
    assert!(left["blocked_by"].is_string(), "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key("tie")).await;
    println!("DENSE tie applied {}", applied["result"]["drc"]);
    assert_eq!(applied["result"]["verified"], true, "{applied}");

    // R1: the signal nets ripped up and routed again with too little time.
    if !freerouting_configured() {
        eprintln!("the autoroute part is skipped: set up Freerouting");
        return;
    }
    let signals: Vec<&String> = nets["result"]["nets"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(n, v)| *n != "GND" && !n.starts_with('+') && v["pads"].as_array().unwrap().len() > 1)
        .map(|(n, _)| n)
        .collect();
    let rip = mcp
        .call(
            "pcb_track_edit_plan",
            json!({ "session_id": id, "select": { "nets": signals }, "action": "delete" }),
        )
        .await;
    assert_eq!(rip["ok"], true, "{rip}");
    let ripped = apply_board(&mut mcp, &id, &rip, &key("rip")).await;
    println!("DENSE ripped {}", ripped["result"]["drc"]);
    assert_eq!(ripped["ok"], true, "{ripped}");
    let started = std::time::Instant::now();
    let plan = mcp
        .call(
            "pcb_autoroute_plan",
            json!({ "session_id": id, "nets": signals, "passes": 200, "time_limit_s": 20 }),
        )
        .await;
    println!("DENSE autoroute returned after {:.0?}", started.elapsed());
    assert_eq!(plan["ok"], true, "a run cut short still gives a plan: {plan}");
    println!("DENSE router {}", plan["result"]["router"]);
    println!("DENSE warnings {}", plan["result"]["warnings"]);
    println!("DENSE unrouted {}", plan["result"]["unrouted_connections"]);
    assert_eq!(plan["result"]["partial"], true, "{plan}");
    let listed = plan["result"]["unrouted_connections"]["count"].as_u64().unwrap();
    let applied = apply_board(&mut mcp, &id, &plan, &key("partial")).await;
    println!(
        "DENSE partial applied: verified {} problems {} drc {}",
        applied["result"]["verified"], applied["result"]["problems"], applied["result"]["drc"]
    );
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    println!("DENSE taken out {}", applied["result"]["runs_taken_out"]);
    println!(
        "DENSE listed {listed}, KiCad's own unrouted count {}",
        applied["result"]["drc"]["unrouted_after"]
    );
    mcp.call("pcb_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Phase 26 (P8): an empty board made in an empty folder, given layers, an outline, and layer
/// types, and read again from its file.
#[tokio::test]
async fn live_board_is_created() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-create-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let pcb = dir.join("fresh.kicad_pcb");
    let mut mcp = Mcp::start().await;
    let ask = |provider: &str| json!({ "pcb_path": pcb, "provider": provider, "create": true });
    let wrong = mcp.call("pcb_open", ask("file")).await;
    assert_eq!(wrong["ok"], false, "{wrong}");
    let opened = mcp.call("pcb_open", ask("headless")).await;
    assert_eq!(opened["ok"], true, "{opened}");
    assert_eq!(opened["result"]["created"], true, "{opened}");
    assert!(pcb.is_file() && pcb.with_extension("kicad_pro").is_file());
    let id = opened["result"]["session_id"].clone();
    let again = mcp.call("pcb_open", ask("headless")).await;
    assert!(
        again["error"]["message"].as_str().unwrap().contains("already exists"),
        "{again}"
    );
    let steps = [
        (
            "pcb_stackup_plan",
            json!({ "session_id": id, "preset": "four_layer_1_6" }),
        ),
        (
            "pcb_rules_plan",
            json!({ "session_id": id, "layer_types": { "In1.Cu": "power" }, "minimums": { "thermal_spokes": 1 } }),
        ),
        (
            "pcb_outline_plan",
            json!({ "session_id": id, "width_mm": 40.0, "height_mm": 30.0, "origin": { "x_mm": 100.0, "y_mm": 100.0 } }),
        ),
    ];
    for (i, (tool, args)) in steps.into_iter().enumerate() {
        let plan = mcp.call(tool, args).await;
        assert_eq!(plan["ok"], true, "{tool}: {plan}");
        let key = format!("pcb-create-{i}-{}", std::process::id());
        let applied = apply_board(&mut mcp, &id, &plan, &key).await;
        assert_eq!(applied["result"]["verified"], true, "{tool}: {applied}");
    }
    let saved = mcp.call("pcb_save", json!({ "session_id": id })).await;
    assert_eq!(saved["ok"], true, "{saved}");
    mcp.call("pcb_close", json!({ "session_id": id })).await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let info = mcp.call("pcb_info", json!({ "session_id": id })).await;
    assert_eq!(
        info["result"]["copper_layers"],
        json!(["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]),
        "{info}"
    );
    assert!(info["result"]["outline"].is_object(), "{info}");
    let rules = mcp.call("pcb_rules", json!({ "session_id": id })).await;
    assert_eq!(rules["result"]["layer_types"]["In1.Cu"], "power", "{rules}");
    assert_eq!(rules["result"]["layer_types"]["In2.Cu"], "signal", "{rules}");
    assert_eq!(rules["result"]["fewest_thermal_spokes"], 1, "{rules}");
    mcp.call("pcb_close", json!({ "session_id": id })).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Phase 26 on a dense board with pours and 3D models (THINGSVU_LIVE_BOARD, whose folder is
/// copied): what the plan calls done for P1 to P7.
#[tokio::test]
async fn live_dense_board_pours_models_names_and_layers() {
    let board = std::env::var_os("THINGSVU_LIVE_BOARD").map(std::path::PathBuf::from);
    let (Ok("1"), Some(source)) = (std::env::var("KICAD_LIVE").as_deref(), board) else {
        eprintln!("skipped: set KICAD_LIVE=1 and THINGSVU_LIVE_BOARD");
        return;
    };
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(e.file_name());
            if e.path().is_dir() {
                copy(&e.path(), &target);
            } else if e.path().extension().is_none_or(|x| x != "lck") {
                std::fs::copy(e.path(), target).unwrap();
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-p26-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy(source.parent().unwrap(), &dir);
    let pcb = dir.join(source.file_name().unwrap());
    // Rules of its own may allow single pads fewer spokes, which the count does not know.
    let _ = std::fs::remove_file(pcb.with_extension("kicad_dru"));
    let mut mcp = Mcp::start().await;
    let mut n = 0;
    let mut key = || {
        n += 1;
        format!("pcb-p26-{n}-{}", std::process::id())
    };
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let session = json!({ "session_id": id });

    // P2: a new clearance leaves the pour's other settings, its id, and the other pours.
    let before = mcp.call("pcb_zone_edit_plan", session.clone()).await;
    let pours = before["result"]["pours"].as_array().unwrap().clone();
    println!(
        "P26 pours: {}",
        pours
            .iter()
            .map(|p| format!("{} {} {}", p["name"], p["net"], p["layers"]))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let one = &pours[0];
    let clearance = one["clearance"].as_f64().unwrap() + 0.05;
    let plan = mcp
        .call(
            "pcb_zone_edit_plan",
            json!({ "session_id": id, "zones": [{ "zone": one["id"], "clearance_mm": clearance }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    assert_eq!(
        plan["result"]["operations"][0]["changes"].as_array().unwrap().len(),
        1,
        "{plan}"
    );
    // More clearance can starve pads; the apply then puts the pour back.
    let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
    println!(
        "P26 clearance {clearance}: verified {}, rolled back {}, DRC before {} after {}, too few {}",
        applied["result"]["verified"],
        applied["result"]["rollback"]["rolled_back"],
        applied["result"]["drc"]["by_type_before"],
        applied["result"]["drc"]["by_type_after"],
        applied["result"]["thermal_spokes"]["too_few"]
    );
    println!("P26 new violations {}", applied["result"]["drc"]["new_violations"]);
    assert_eq!(
        applied["result"]["thermal_spokes"]["too_few"].as_array().unwrap().len() as u64,
        applied["result"]["drc"]["by_type_after"]["starved_thermal"]
            .as_u64()
            .unwrap_or(0),
    );
    fn same_pours(want: &[Value], got: &Value) {
        let got = got["result"]["pours"].as_array().unwrap();
        assert_eq!(want.len(), got.len());
        for (w, a) in want.iter().zip(got) {
            for (name, value) in w.as_object().unwrap() {
                let same = match (value.as_f64(), a[name].as_f64()) {
                    (Some(x), Some(y)) => (x - y).abs() < 1e-6,
                    _ => value == &a[name],
                };
                assert!(same, "{name}: {value} became {}", a[name]);
            }
        }
    }
    if applied["result"]["rollback"]["rolled_back"] == true {
        let after = mcp.call("pcb_zone_edit_plan", session.clone()).await;
        same_pours(&pours, &after);
        let plan = mcp
            .call(
                "pcb_zone_edit_plan",
                json!({ "session_id": id, "zones": [{ "zone": one["id"], "clearance_mm": clearance }] }),
            )
            .await;
        let kept = mcp
            .call(
                "pcb_apply_plan",
                json!({ "session_id": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                    "idempotency_key": key(), "keep_if_unverified": true }),
            )
            .await;
        assert_eq!(kept["result"]["applied"], true, "{kept}");
    } else {
        assert_eq!(applied["result"]["verified"], true, "{applied}");
    }
    let after = mcp.call("pcb_zone_edit_plan", session.clone()).await;
    let mut want = pours.clone();
    want[0]["clearance"] = json!(clearance);
    same_pours(&want, &after);
    let plan = mcp
        .call(
            "pcb_zone_edit_plan",
            json!({ "session_id": id, "zones": [{ "zone": one["id"], "clearance_mm": one["clearance"] }] }),
        )
        .await;
    let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let after = mcp.call("pcb_zone_edit_plan", session.clone()).await;
    same_pours(&pours, &after);

    // P1: a save with a refill needs no refill for DRC.
    let saved = mcp
        .call("pcb_save", json!({ "session_id": id, "refill_zones": true }))
        .await;
    assert_eq!(saved["result"]["zones_refilled"], true, "{saved}");
    let mut drc = Vec::new();
    for refill in [false, true] {
        let r = mcp
            .call(
                "pcb_run_drc",
                json!({ "session_id": id, "refill_zones": refill, "summary_only": true }),
            )
            .await;
        assert_eq!(r["ok"], true, "{r}");
        println!("P26 DRC refill {refill}: {}", r["result"]["by_severity"]);
        drc.push((r["result"]["by_type"].clone(), r["result"]["unrouted"].clone()));
    }
    assert_eq!(drc[0], drc[1]);

    // P3: with four spokes asked of every pad, the count names the pads DRC calls starved.
    let least = |n: u32| json!({ "session_id": id, "minimums": { "thermal_spokes": n }, "severities": { "starved_thermal": "error" } });
    let plan = mcp.call("pcb_rules_plan", least(4)).await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let spokes = mcp
        .call("pcb_connectivity", json!({ "session_id": id, "spokes": true }))
        .await;
    assert_eq!(spokes["ok"], true, "{spokes}");
    let spokes = &spokes["result"]["thermal_spokes"];
    println!(
        "P26 spokes: {} pads, by count {}",
        spokes["summary"]["counted"], spokes["summary"]["by_count"]
    );
    // Per pad and layer. DRC gives the number unless some spokes go to an isolated piece.
    let counted: std::collections::BTreeMap<String, u64> = spokes["summary"]["too_few"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let on = format!("{} {}", s["pad"].as_str().unwrap(), s["layer"].as_str().unwrap());
            (on, s["spokes"].as_u64().unwrap())
        })
        .collect();
    let r = mcp
        .call(
            "pcb_run_drc",
            json!({ "session_id": id, "refill_zones": false, "types": ["starved_thermal"], "limit": 1000 }),
        )
        .await;
    let starved: std::collections::BTreeMap<String, Option<u64>> = r["result"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            // "(layer F.Cu; ... actual 2)", and "PTH pad 1 [GND] of J1" or "Pad 3 [GND] of C1 on F.Cu".
            let text = v["description"].as_str().unwrap();
            let layer = text.split("(layer ").nth(1).unwrap().split(';').next().unwrap();
            let actual = text
                .split("actual ")
                .nth(1)
                .map(|t| t.trim_end_matches(')').parse().unwrap());
            let pad = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| i["what"].as_str())
                .find(|d| d.to_lowercase().contains("pad ") && d.contains(" of "))
                .unwrap_or_else(|| panic!("no pad in {v}"));
            let number = pad.to_lowercase();
            let number = number
                .split("pad ")
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .to_uppercase();
            let part = pad.split(" of ").nth(1).unwrap().split(' ').next().unwrap();
            (format!("{part}.{number} {layer}"), actual)
        })
        .collect();
    println!("P26 starved by DRC {}, by the count {}", starved.len(), counted.len());
    for (on, n) in &counted {
        if starved.get(on).is_none_or(|a| a.is_some_and(|a| a != *n)) {
            println!("P26 differs {on}: count {n}, DRC {:?}", starved.get(on));
        }
    }
    assert!(starved
        .iter()
        .all(|(on, a)| counted.get(on).is_some_and(|n| a.is_none_or(|a| a == *n))));
    assert_eq!(starved.len(), counted.len());
    assert!(!starved.is_empty());
    let plan = mcp.call("pcb_rules_plan", least(2)).await;
    apply_board(&mut mcp, &id, &plan, &key()).await;

    // P3: a pad's spokes turned to an X.
    let list = mcp
        .call("pcb_list_footprints", json!({ "session_id": id, "detail": "full" }))
        .await;
    let four = spokes["pads"].as_array().unwrap().iter().find(|s| {
        let (part, number) = s["pad"].as_str().unwrap().split_once('.').unwrap();
        s["spokes"] == 4
            && footprint(&list, part)["detail"]["pads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["number"] == number && p["spoke_angle_deg"] == 90.0)
    });
    if let Some(s) = four {
        let turned = json!({ "session_id": id, "pad_connections": [{ "pad": s["pad"], "spoke_angle_deg": 45.0 }] });
        let plan = mcp.call("pcb_zone_plan", turned).await;
        assert_eq!(plan["ok"], true, "{plan}");
        let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
        println!(
            "P26 spokes of {} turned: verified {}, problems {}",
            s["pad"], applied["result"]["verified"], applied["result"]["problems"]
        );
        assert!(
            !applied["result"]["problems"].to_string().contains("turned"),
            "{applied}"
        );
    } else {
        println!("P26 no pad with four upright spokes to turn");
    }

    // P4: a 3D model moved and a second one added are read back and seen in the render.
    let part = list["result"]["footprints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| {
            f["side"] != "back"
                && f["detail"]["models"]
                    .as_array()
                    .is_some_and(|m| m.len() == 1 && m[0]["file"].as_str().unwrap().starts_with("${KIPRJMOD}"))
        })
        .unwrap();
    let model = part["detail"]["models"][0].clone();
    async fn picture(mcp: &mut Mcp, id: &Value) -> String {
        let r = mcp
            .call(
                "pcb_render",
                json!({ "session_id": id, "width": 1200, "height": 900, "view": "isometric" }),
            )
            .await;
        assert_eq!(r["ok"], true, "{r}");
        r["result"].to_string()
    }
    let first = picture(&mut mcp, &id).await;
    let edits = json!([
        { "offset_mm": [0.0, 0.0, 15.0] },
        { "action": "add", "file": model["file"], "offset_mm": [0.0, 0.0, 30.0] },
    ]);
    let plan = mcp
        .call(
            "pcb_footprint_edit_plan",
            json!({ "session_id": id, "footprints": [{ "reference": part["reference"], "models": edits, "allow_locked": true }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let second = picture(&mut mcp, &id).await;
    println!("P26 render before {}", first.chars().take(400).collect::<String>());
    println!("P26 render after {}", second.chars().take(400).collect::<String>());
    let missing = json!({ "session_id": id, "footprints": [{ "reference": part["reference"], "models": [
        { "action": "add", "file": "${KIPRJMOD}/not-there.step" }], "allow_locked": true }] });
    let plan = mcp.call("pcb_footprint_edit_plan", missing).await;
    assert!(plan["warnings"].to_string().contains("is not there"), "{plan}");

    // P6: every reference placed again, with both turns and 0.8 mm as the least height.
    let tidy = json!({ "session_id": id, "all": true, "turn": true, "min_height_mm": 0.8 });
    let plan = mcp.call("pcb_silk_tidy_plan", tidy.clone()).await;
    assert_eq!(plan["ok"], true, "{plan}");
    let r = &plan["result"];
    let count = |v: &Value| v.as_array().unwrap().len();
    println!(
        "P26 tidy: {} moved, {} turned, {} smaller, {} do not fit, findings {} before, {} after",
        count(&r["moved"]),
        r["moved"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["turned"] == true)
            .count(),
        r["moved"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| !m["height"].is_null())
            .count(),
        count(&r["unplaced"]),
        count(&r["findings_before"]),
        count(&r["findings_after"])
    );
    println!("P26 do not fit: {}", r["unplaced"]);
    println!("P26 findings after: {}", r["findings_after"]);
    assert!(count(&r["unplaced"]) <= 8, "{}", r["unplaced"]);
    let mut hide = tidy;
    hide["hide_unplaced"] = json!(true);
    let plan = mcp.call("pcb_silk_tidy_plan", hide).await;
    assert_eq!(plan["ok"], true, "{plan}");
    let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let left = applied["result"]["silkscreen_after"]["findings"].as_array().unwrap();
    println!("P26 silkscreen after: {}", json!(left));
    let on_pads: Vec<_> = left
        .iter()
        .filter(|f| f["field"] != "text" && !f["over_pads"].as_array().unwrap().is_empty())
        .collect();
    assert!(on_pads.is_empty(), "{on_pads:?}");

    // P7: refused with unsaved changes; then only the two layer lines change in the file.
    let types = |kind: &str| json!({ "session_id": id, "layer_types": { "In1.Cu": kind, "In2.Cu": kind } });
    let rules = mcp.call("pcb_rules", session.clone()).await;
    let now = rules["result"]["layer_types"]["In1.Cu"].as_str().unwrap().to_owned();
    let other = if now == "power" { "signal" } else { "power" };
    let plan = mcp.call("pcb_rules_plan", types(other)).await;
    let refused = apply_board(&mut mcp, &id, &plan, &key()).await;
    assert!(
        refused["error"]["message"].as_str().unwrap().contains("save it first"),
        "{refused}"
    );
    let saved = mcp
        .call("pcb_save", json!({ "session_id": id, "refill_zones": true }))
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let text = || std::fs::read_to_string(&pcb).unwrap();
    let was = text();
    for kind in [other, now.as_str()] {
        let plan = mcp.call("pcb_rules_plan", types(kind)).await;
        assert_eq!(plan["ok"], true, "{plan}");
        let applied = apply_board(&mut mcp, &id, &plan, &key()).await;
        assert_eq!(applied["result"]["verified"], true, "{applied}");
        let saved = mcp.call("pcb_save", session.clone()).await;
        assert_eq!(saved["ok"], true, "{saved}");
        let is = text();
        let changed: Vec<_> = was.lines().zip(is.lines()).filter(|(a, b)| a != b).collect();
        println!("P26 layers {kind}: {changed:?}");
        assert_eq!(was.lines().count(), is.lines().count());
        assert_eq!(changed.len(), if kind == other { 2 } else { 0 }, "{changed:?}");
    }
    mcp.call("pcb_close", session).await;
    let _ = std::fs::remove_dir_all(&dir);
}

fn copy_folder(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let name = e.file_name();
        let lock = name.to_string_lossy().ends_with(".lck");
        if e.file_type().unwrap().is_dir() {
            copy_folder(&e.path(), &to.join(name));
        } else if !lock {
            std::fs::copy(e.path(), to.join(name)).unwrap();
        }
    }
}

/// Every net of the project: its name and its pins.
async fn nets_by_name(mcp: &mut Mcp, id: &Value) -> std::collections::BTreeMap<String, Vec<String>> {
    let nets = mcp.call("sch_get_netlist", json!({ "session_id": id })).await;
    assert_eq!(nets["ok"], true, "{nets}");
    nets["result"]["nets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            let mut pins: Vec<String> = n["pins"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| format!("{}.{}", p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()))
                .filter(|p| !p.starts_with('#'))
                .collect();
            pins.sort();
            (n["name"].as_str().unwrap().to_owned(), pins)
        })
        .collect()
}

/// The nets that differ between two reads, for a message.
fn nets_that_differ(
    a: &std::collections::BTreeMap<String, Vec<String>>,
    b: &std::collections::BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    // A net KiCad named itself takes the sheet's path once a label joins it: `/RTC/Net-(JP4-A)`.
    let own_names = |nets: &std::collections::BTreeMap<String, Vec<String>>| {
        nets.iter()
            .map(|(name, pins)| (name[name.find("Net-(").unwrap_or(0)..].to_owned(), pins.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let (a, b) = (&own_names(a), &own_names(b));
    let names: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).collect();
    names
        .into_iter()
        .filter(|n| a.get(*n) != b.get(*n))
        .map(|n| format!("{n}: {:?} -> {:?}", a.get(n), b.get(n)))
        .collect()
}

async fn layout_of(mcp: &mut Mcp, id: &Value, sheet: &str) -> Value {
    let layout = mcp
        .call("sch_describe_layout", json!({ "session_id": id, "sheet": sheet }))
        .await;
    assert_eq!(layout["ok"], true, "{layout}");
    layout["result"].clone()
}

/// Labels and power symbols that say the same net at the same place.
fn doubled_names(layout: &Value) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut doubled = Vec::new();
    for (list, text) in [
        ("labels", "text"),
        ("global_labels", "text"),
        ("hierarchical_labels", "text"),
        ("power_symbol_items", "net"),
    ] {
        for item in layout[list].as_array().unwrap() {
            let on = format!("{} at {}", item[text], item["at"]);
            if !seen.insert(on.clone()) {
                doubled.push(on);
            }
        }
    }
    doubled
}

fn global_names(layout: &Value) -> std::collections::BTreeSet<String> {
    layout["global_labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["text"].as_str().unwrap().to_owned())
        .collect()
}

/// Phase 27: the sheets of a hierarchical project are changed from the session on its root file,
/// with tools only. Set THINGSVU_LIVE_SCHEMATIC to the root `.kicad_sch`; its folder is copied and
/// only the copy changes. THINGSVU_LIVE_SHEETS names the sheets (default RS485, RTC, Expansion).
#[tokio::test]
async fn live_sheets_are_changed_from_the_root_through_the_file_provider() {
    sheets_flow("file").await;
}

#[tokio::test]
async fn live_sheets_are_changed_from_the_root_through_the_api() {
    sheets_flow("headless").await;
}

async fn sheets_flow(provider: &str) {
    let source = std::env::var_os("THINGSVU_LIVE_SCHEMATIC").map(std::path::PathBuf::from);
    let (Ok("1"), Some(source)) = (std::env::var("KICAD_LIVE").as_deref(), source) else {
        eprintln!("skipped: set KICAD_LIVE=1 and THINGSVU_LIVE_SCHEMATIC");
        return;
    };
    let dir = std::env::temp_dir().join(format!("thingsvu-p27-{provider}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_folder(source.parent().unwrap(), &dir);
    let root = dir.join(source.file_name().unwrap());
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("session_open", json!({ "schematic_path": root, "provider": provider }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let mut n = 0;
    let mut key = || {
        n += 1;
        format!("p27-{provider}-{n:03}-{}", std::process::id())
    };
    macro_rules! applied {
        ($what:expr, $plan:expr) => {{
            let plan = $plan;
            assert_eq!(plan["ok"], true, "{}: {plan}", $what);
            assert_eq!(plan["result"]["can_apply"], true, "{}: {}", $what, plan["result"]["findings"]);
            let r = apply_sch_plan(&mut mcp, &id, &plan, &key()).await;
            assert_eq!(r["result"]["verified"], true, "{}: {r}", $what);
            if provider == "headless" {
                let saved = mcp.call("sch_save", json!({ "session_id": id })).await;
                assert_eq!(saved["ok"], true, "{saved}");
            }
            (plan, r)
        }};
    }
    let hierarchy = mcp.call("sch_hierarchy", json!({ "session_id": id })).await;
    let wanted = std::env::var("THINGSVU_LIVE_SHEETS").unwrap_or_else(|_| "RS485,RTC,Expansion".into());
    let all: Vec<String> = hierarchy["result"]["sheets"]
        .as_array()
        .unwrap_or_else(|| panic!("{hierarchy}"))
        .iter()
        .map(|s| s["path"].as_str().unwrap().to_owned())
        .collect();
    println!("P27 {provider} sheets {all:?}");
    let sheets: Vec<String> = wanted
        .split(',')
        .map(|w| {
            all.iter()
                .find(|p| p.to_lowercase().contains(&w.trim().to_lowercase()))
                .unwrap_or_else(|| panic!("no sheet {w} in {all:?}"))
                .clone()
        })
        .collect();
    let original = nets_by_name(&mut mcp, &id).await;

    // S3: a field on one part of every sheet, in one plan.
    let mut edits = Vec::new();
    for sheet in &all {
        let layout = layout_of(&mut mcp, &id, sheet).await;
        if let Some(part) = layout["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| !p["reference"].as_str().unwrap().starts_with('#'))
        {
            edits.push(json!({ "reference": part["reference"], "fields": { "LCSC": "C27000", "P27": "yes" } }));
        }
    }
    let (plan, _) = applied!(
        "fields",
        mcp.call("sch_set_fields_plan", json!({ "session_id": id, "edits": edits }))
            .await
    );
    println!(
        "P27 {provider} fields on {} sheets",
        plan["result"]["sheet_fields"].as_array().unwrap().len()
    );
    assert!(plan["result"]["sheet_fields"].as_array().unwrap().len() > 1, "{plan}");
    let bom = mcp.call("bom_get", json!({ "session_id": id })).await.to_string();
    assert!(bom.contains("C27000"), "{bom}");
    let nets = nets_by_name(&mut mcp, &id).await;
    assert_eq!(nets_that_differ(&original, &nets), Vec::<String>::new());

    for sheet in &sheets {
        let at = json!({ "session_id": id, "sheet": sheet });
        let with = |more: Value| {
            let mut args = at.clone();
            args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            args
        };
        let before = layout_of(&mut mcp, &id, sheet).await;
        println!("P27 {provider} {sheet} doubled before: {:?}", doubled_names(&before));

        // S1: every wire and junction is taken away and drawn again from their coordinates.
        let ids: Vec<Value> = ["wires", "junctions"]
            .iter()
            .flat_map(|k| before[*k].as_array().unwrap())
            .map(|i| i["id"].clone())
            .collect();
        applied!(
            "remove wires",
            mcp.call("sch_edit_items_plan", with(json!({ "remove": ids }))).await
        );
        let end = |p: &Value| json!({ "x_mm": p["x"], "y_mm": p["y"] });
        let wires: Vec<Value> = before["wires"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| json!({ "from": end(&w["from"]), "to": end(&w["to"]) }))
            .collect();
        let (plan, _) = applied!(
            "wires",
            mcp.call("sch_wire_plan", with(json!({ "wires": wires }))).await
        );
        println!(
            "P27 {provider} {sheet} wired again: {} wires, counts {}, findings {}",
            wires.len(),
            plan["result"]["counts"],
            plan["result"]["findings"]
        );
        let nets = nets_by_name(&mut mcp, &id).await;
        assert_eq!(
            nets_that_differ(&original, &nets),
            Vec::<String>::new(),
            "{sheet} wired"
        );

        // S4: a dashed, coloured box.
        let part = before["parts"].as_array().unwrap()[0]["reference"].clone();
        applied!(
            "box",
            mcp.call(
                "sch_draw_plan",
                with(json!({ "items": [{ "kind": "box_around", "parts": [part], "title": "P27", "style": "dash", "color": "#1E88E5" }] })),
            )
            .await
        );
        let layout = layout_of(&mut mcp, &id, sheet).await;
        let boxed = layout["drawings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["stroke"]["color"].is_object() || d["stroke"]["color"].is_string())
            .unwrap_or_else(|| panic!("no coloured box in {}", layout["drawings"]));
        assert_eq!(boxed["stroke"]["style"], "dash", "{boxed}");

        // S5: the page changes twice, with the drawing moved to its middle each time.
        for size in ["A3", "A4"] {
            let plan = mcp.call("sch_page_plan", with(json!({ "size": size }))).await;
            if plan["result"]["findings"].to_string().contains("NOTHING_TO_CHANGE") {
                continue;
            }
            applied!("page", plan);
            let (plan, _) = applied!(
                "shift",
                mcp.call("sch_shift_plan", with(json!({ "centre": true }))).await
            );
            println!(
                "P27 {provider} {sheet} on {size}: shift {} findings {}",
                plan["result"]["shift_mm"], plan["result"]["findings"]
            );
            let nets = nets_by_name(&mut mcp, &id).await;
            assert_eq!(
                nets_that_differ(&original, &nets),
                Vec::<String>::new(),
                "{sheet} {size}"
            );
        }

        // S2: a part is moved and the sheet wired again by itself.
        let loose = before["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["pins"].as_array().unwrap().len() == 2)
            .unwrap_or(&before["parts"][0])["reference"]
            .clone();
        // To the right of everything else.
        let layout = layout_of(&mut mcp, &id, sheet).await;
        let edge = layout["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["body"]["max"]["x"].as_f64())
            .fold(0.0, f64::max);
        let now = layout["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["reference"] == loose)
            .unwrap()["at"]
            .clone();
        applied!(
            "arrange",
            mcp.call(
                "sch_arrange_plan",
                with(json!({ "edits": [{ "reference": loose, "x_mm": edge + 12.7, "y_mm": now["y"] }] })),
            )
            .await
        );
        let plan = mcp.call("sch_reconnect_plan", at.clone()).await;
        println!("P27 {provider} {sheet} reconnect {}", plan["result"]["findings"]);
        applied!("reconnect", plan);
        let nets = nets_by_name(&mut mcp, &id).await;
        assert_eq!(
            nets_that_differ(&original, &nets),
            Vec::<String>::new(),
            "{sheet} reconnected"
        );

        // B8: laid out again; no doubled names, no new global names, on the page.
        let review = mcp.call("sch_review", at.clone()).await;
        assert_eq!(
            review["result"]["tidy"]["possible"], true,
            "{}",
            review["result"]["tidy"]
        );
        println!("P27 {provider} {sheet} next {}", review["result"]["next"]);
        for round in 1..=2 {
            let plan = mcp.call("sch_tidy_plan", at.clone()).await;
            println!(
                "P27 {provider} {sheet} tidy {round}: counts {} findings {} fallback {}",
                plan["result"]["counts"], plan["result"]["findings"], plan["result"]["fallback_nets"]
            );
            applied!("tidy", plan);
            let after = layout_of(&mut mcp, &id, sheet).await;
            assert_eq!(doubled_names(&after), Vec::<String>::new(), "{sheet}");
            assert_eq!(global_names(&after), global_names(&before), "{sheet}");
            let nets = nets_by_name(&mut mcp, &id).await;
            assert_eq!(
                nets_that_differ(&original, &nets),
                Vec::<String>::new(),
                "{sheet} tidied"
            );
        }
        let plan = mcp.call("sch_declutter_plan", at.clone()).await;
        applied!("declutter", plan);
        let picture = mcp.call("sch_render", with(json!({ "width": 1600 }))).await;
        println!(
            "P27 {provider} {sheet} render {}",
            picture["result"].to_string().chars().take(300).collect::<String>()
        );
    }
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!(
        "P27 {provider} ERC {}",
        erc["result"].to_string().chars().take(1500).collect::<String>()
    );
    println!("P27 {provider} copy kept at {}", dir.display());
    mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
}

/// Phase 27.6: a vendor symbol with every pin passive is imported with its pin types, placed, and
/// passes ERC with no edits by hand.
#[tokio::test]
async fn live_imported_regulator_passes_erc() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-p27-reg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let sch = dir.join("reg.kicad_sch");
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": sch, "create": true, "provider": "headless" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let mut passive = part_fixture("tv-ldo33.kicad_sym");
    for kind in ["power_in", "input", "no_connect", "power_out"] {
        passive = passive.replace(&format!("(pin {kind} line"), "(pin passive line");
    }
    let import = |types: Value| {
        json!({ "session_id": id, "parts": [{ "mpn": "TV-LDO33", "symbol_text": passive,
            "footprint_text": part_fixture("tv-ldo33.kicad_mod"), "pin_types": types }] })
    };
    let plain = mcp.call("lib_import_plan", import(json!({}))).await;
    assert!(plain.to_string().contains("SYMBOL_ALL_PASSIVE"), "{plain}");
    let wrong = mcp.call("lib_import_plan", import(json!({ "OUT": "power_out" }))).await;
    assert_eq!(wrong["ok"], false, "{wrong}");
    assert!(wrong.to_string().contains("no pin OUT"), "{wrong}");
    let types = json!({ "VIN": "power_in", "GND": "power_in", "EN": "input", "NC": "no_connect", "5": "power_out" });
    let plan = mcp.call("lib_import_plan", import(types)).await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    assert!(!plan.to_string().contains("SYMBOL_ALL_PASSIVE"), "{plan}");
    let applied = mcp
        .call(
            "lib_apply_plan",
            json!({ "plan_id": plan["result"]["plan_id"], "confirm": true, "idempotency_key": format!("p27-lib-{}", std::process::id()) }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    let pin = |c: &str, p: &str| json!({ "component_id": c, "pin_number": p });
    let circuit = json!({ "schema_version": 1, "name": "reg",
        "components": [
            { "id": "u1", "library_id": "thingsvu:TV-LDO33", "value": "TV-LDO33" },
            { "id": "c1", "library_id": "Device:C", "value": "1uF" },
            { "id": "c2", "library_id": "Device:C", "value": "1uF" } ],
        "nets": [
            { "name": "+5V", "pins": [pin("u1", "1"), pin("u1", "3"), pin("c1", "1")] },
            { "name": "GND", "pins": [pin("u1", "2"), pin("c1", "2"), pin("c2", "2")] },
            { "name": "+3V3", "pins": [pin("u1", "5"), pin("c2", "1")] } ],
        "no_connects": [pin("u1", "4")], "power_flags": ["+5V", "GND"] });
    let plan = mcp
        .call("sch_plan_changes", json!({ "session_id": id, "circuit": circuit }))
        .await;
    assert_eq!(plan["result"]["can_apply"], true, "{plan}");
    let applied = apply_sch_plan(&mut mcp, &id, &plan, &format!("p27-reg-{}", std::process::id())).await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    mcp.call("sch_save", json!({ "session_id": id })).await;
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!("P27 regulator ERC {}", erc["result"]);
    let errors: Vec<_> = erc["result"]["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["severity"] == "error")
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // The project's own libraries are found, although the checks run on a copy elsewhere.
    assert!(!erc.to_string().contains("lib_symbol_issues"), "{erc}");
    let pcb = dir.join("reg.kicad_pcb");
    let parts = std::fs::read_dir(dir.join("libraries/thingsvu.pretty")).unwrap();
    let part = parts.flatten().next().unwrap().path();
    let part = part.file_stem().unwrap().to_string_lossy();
    std::fs::write(
        &pcb,
        r#"(kicad_pcb (version 20260206) (generator "pcbnew")
  (footprint "thingsvu:TV-LDO33" (layer "F.Cu") (uuid "11111111-1111-4111-8111-111111111111") (at 100 100)
    (property "Reference" "U1" (at 0 0 0) (layer "F.SilkS") (uuid "22222222-2222-4222-8222-222222222222"))
    (property "Value" "x" (at 0 0 0) (layer "F.Fab") (uuid "33333333-3333-4333-8333-333333333333"))
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (uuid "44444444-4444-4444-8444-444444444444"))))"#
            .replace("thingsvu:TV-LDO33", &format!("thingsvu:{part}")),
    )
    .unwrap();
    let board = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "file" }))
        .await;
    let drc = mcp
        .call("pcb_run_drc", json!({ "session_id": board["result"]["session_id"] }))
        .await;
    println!("P27 regulator DRC {}", drc["result"]["by_type"]);
    assert_eq!(drc["ok"], true, "{drc}");
    assert!(!drc.to_string().contains("lib_footprint_issues"), "{drc}");
    mcp.call("session_close", json!({ "session_id": id, "discard_unsaved": true }))
        .await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Phase 27's last check: the main steps of a board on a copy, with tools only and no file edited
/// by hand: a new sheet, a circuit on it, moved and wired again, a box, a page, part numbers, ERC,
/// the board brought up to date, parts placed and routed, DRC, and the fabrication files. Set
/// THINGSVU_LIVE_SCHEMATIC to the root `.kicad_sch` of the ThingsVU Node board: the parts go to
/// places that are free on it.
#[tokio::test]
async fn live_board_steps_need_no_file_edits() {
    let source = std::env::var_os("THINGSVU_LIVE_SCHEMATIC").map(std::path::PathBuf::from);
    let (Ok("1"), Some(source)) = (std::env::var("KICAD_LIVE").as_deref(), source) else {
        eprintln!("skipped: set KICAD_LIVE=1 and THINGSVU_LIVE_SCHEMATIC");
        return;
    };
    let dir = std::env::temp_dir().join(format!("thingsvu-p27-steps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_folder(source.parent().unwrap(), &dir);
    let root = dir.join(source.file_name().unwrap());
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("session_open", json!({ "schematic_path": root, "provider": "file" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();
    let sheet = "/P27 Test/";
    let pin = |c: &str, n: u8| json!({ "component_id": c, "pin_number": n.to_string() });
    let port = json!({ "kind": "global", "shape": "input" });
    let part = |id: &str, lib: &str, value: &str, reference: &str, footprint: &str| {
        json!({ "id": id, "library_id": lib, "value": value, "reference_preference": reference,
            "footprint": footprint })
    };
    let r0805 = "Resistor_SMD:R_0805_2012Metric";
    let steps = [
        (
            "sch_sheet_plan",
            json!({ "add": [{ "name": "P27 Test", "x_mm": 200, "y_mm": 120, "width_mm": 40, "height_mm": 20 }] }),
        ),
        (
            "sch_plan_changes",
            json!({ "sheet": sheet, "circuit": { "schema_version": 1, "name": "led",
                "components": [
                    part("r1", "Device:R", "1k", "R90", r0805),
                    part("d1", "Device:LED", "red", "D90", "LED_SMD:LED_0805_2012Metric"),
                    part("r2", "Device:R", "10k", "R91", r0805),
                ],
                "nets": [
                    { "name": "P27_A", "pins": [pin("r1", 1)], "port": port },
                    { "name": "LED_A", "pins": [pin("r1", 2), pin("d1", 2)] },
                    { "name": "GND", "pins": [pin("d1", 1), pin("r2", 2)] },
                    { "name": "P27_B", "pins": [pin("r2", 1)], "port": port },
                ] } }),
        ),
        (
            "sch_arrange_plan",
            json!({ "sheet": sheet, "edits": [{ "reference": "R91", "dx_mm": 25.4, "dy_mm": 0 }] }),
        ),
        ("sch_reconnect_plan", json!({ "sheet": sheet })),
        (
            "sch_wire_plan",
            json!({ "sheet": sheet, "join": ["P27_A", "P27_B"], "wires": [
                { "from": { "pin": "R90.1" }, "to": { "pin": "R91.1" } }] }),
        ),
        (
            "sch_page_plan",
            json!({ "sheet": sheet, "size": "A4", "title": "Test sheet" }),
        ),
        ("sch_shift_plan", json!({ "sheet": sheet, "centre": true })),
        (
            "sch_set_fields_plan",
            json!({ "edits": [
                { "reference": "R90", "fields": { "LCSC": "C17513" } },
                { "reference": "R91", "fields": { "LCSC": "C17414" } },
                { "reference": "D90", "fields": { "LCSC": "C84256" } },
                { "reference": "C1", "fields": { "P27": "yes" } },
            ] }),
        ),
    ];
    for (n, (tool, mut args)) in steps.into_iter().enumerate() {
        args["session_id"] = id.clone();
        let plan = mcp.call(tool, args).await;
        assert_eq!(plan["result"]["can_apply"], true, "{tool}: {plan}");
        let r = apply_sch_plan(&mut mcp, &id, &plan, &format!("p27-steps-{n}-{}", std::process::id())).await;
        assert_eq!(r["result"]["verified"], true, "{tool}: {r}");
        println!("P27 steps {tool} ok");
    }
    let erc = mcp.call("sch_run_erc", json!({ "session_id": id })).await;
    println!("P27 steps ERC errors {}", erc["result"]["errors"]);
    assert_eq!(erc["result"]["errors"], 0, "{erc}");

    let opened = mcp
        .call(
            "pcb_open",
            json!({ "pcb_path": root.with_extension("kicad_pcb"), "provider": "headless" }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let board = opened["result"]["session_id"].clone();
    let steps = [
        ("pcb_update_from_schematic_plan", json!({})),
        (
            "pcb_place_plan",
            json!({ "only": ["R90", "D90", "R91"], "place": [
                { "reference": "R90", "x_mm": 171.5, "y_mm": 130.5, "rotation_deg": 0 },
                { "reference": "D90", "x_mm": 176, "y_mm": 130.5, "rotation_deg": 180 },
                { "reference": "R91", "x_mm": 185, "y_mm": 126, "rotation_deg": 0 },
            ] }),
        ),
        (
            "pcb_route_plan",
            json!({ "routes": [{ "points": [{ "pad": "R90.2" }, { "pad": "D90.2" }] }] }),
        ),
    ];
    for (n, (tool, mut args)) in steps.into_iter().enumerate() {
        args["session_id"] = board.clone();
        let plan = mcp.call(tool, args).await;
        assert_eq!(plan["result"]["can_apply"], true, "{tool}: {plan}");
        let r = mcp
            .call(
                "pcb_apply_plan",
                json!({ "session_id": board, "plan_id": plan["result"]["plan_id"], "confirm": true,
                    "idempotency_key": format!("p27-board-{n}-{}", std::process::id()) }),
            )
            .await;
        assert_eq!(r["result"]["verified"], true, "{tool}: {r}");
        println!("P27 steps {tool} ok");
    }
    let saved = mcp
        .call("pcb_save", json!({ "session_id": board, "refill_zones": true }))
        .await;
    assert_eq!(saved["ok"], true, "{saved}");
    let drc = mcp
        .call(
            "pcb_run_drc",
            json!({ "session_id": board, "summary_only": true, "schematic_parity": true }),
        )
        .await;
    assert_eq!(drc["ok"], true, "{drc}");
    println!("P27 steps DRC {}", drc["result"]);
    // Most of the new parts' pins are not routed, so the package has problems to accept.
    let fab = mcp
        .call(
            "pcb_fab_package",
            json!({ "session_id": board, "output_dir": dir.join("fab-p27"), "accept_problems": true,
                "acceptance_note": "test copy" }),
        )
        .await;
    println!(
        "P27 steps fab {}",
        fab.to_string().chars().take(1500).collect::<String>()
    );
    assert_eq!(fab["ok"], true, "{fab}");
    println!("P27 steps copy kept at {}", dir.display());
}

/// Reads one request, and gives its path and JSON body.
#[cfg(unix)]
async fn read_request(stream: &mut tokio::net::TcpStream) -> (String, Value) {
    let mut reader = BufReader::new(stream);
    let mut path = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        if path.is_empty() {
            path = line.split(' ').nth(1).unwrap_or_default().to_owned();
        }
        if let Some(n) = line.strip_prefix("Content-Length: ") {
            length = n.trim().parse().unwrap();
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    tokio::io::AsyncReadExt::read_exact(&mut reader, &mut body)
        .await
        .unwrap();
    (path, serde_json::from_slice(&body).unwrap())
}

/// A viewer is told of changes, and one that stops answering holds nothing up.
#[cfg(unix)]
#[tokio::test]
async fn a_viewer_is_told_of_changes_and_cannot_delay_them() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-viewer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("viewers")).unwrap();
    let dir = dir.canonicalize().unwrap();
    // Enough of a kicad-cli to open a file session.
    let cli = dir.join("kicad-cli");
    std::fs::write(&cli, "#!/bin/sh\necho 'Version: 11.0.0, release build'\n").unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let board = dir.join("demo.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20260206) (generator \"pcbnew\"))").unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let registration = json!({
        "protocol": "tamra.viewer.bridge/v1", "instanceId": "viewer-1", "credential": "secret",
        "port": listener.local_addr().unwrap().port(), "project": { "dir": dir, "name": "demo" },
    });
    std::fs::write(dir.join("viewers/viewer-1.json"), registration.to_string()).unwrap();

    let mut mcp = Mcp::start_in(
        &[
            "--viewer",
            "--no-log-file",
            "--no-journal",
            "--kicad-cli",
            cli.to_str().unwrap(),
        ],
        &[("TAMRA_VIEWERS_DIR", &dir.join("viewers"))],
    )
    .await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": board, "provider": "file" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = opened["result"]["session_id"].clone();

    // The viewer answers until it has the event of the reload, then takes requests and says nothing.
    let viewer = tokio::spawn(async move {
        let mut seen = Vec::new();
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (path, body) = read_request(&mut stream).await;
            let done = body["state"]["is"] == "reverted";
            seen.push((path, body));
            if done {
                return (listener, stream, seen);
            }
            let answer = json!({ "instanceId": "viewer-1", "acknowledged": 0 }).to_string();
            let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{answer}", answer.len());
            stream.write_all(answer.as_bytes()).await.unwrap();
        }
    });
    // It looks for viewers every five seconds.
    tokio::time::sleep(Duration::from_secs(6)).await;
    let reloaded = mcp.call("pcb_reload", json!({ "session": id })).await;
    assert_eq!(reloaded["ok"], true, "{reloaded}");
    let (_listener, _silent, seen) = tokio::time::timeout(Duration::from_secs(10), viewer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(seen[0].0, "/bridge/v1/attach");
    // The state on attaching, then the change.
    let events: Vec<_> = seen.iter().filter(|(p, _)| p == "/bridge/v1/events").collect();
    let told: Vec<_> = events
        .iter()
        .map(|(_, e)| (e["sequence"].as_u64().unwrap(), e["state"]["is"].as_str().unwrap()))
        .collect();
    assert_eq!(told, [(1, "saved"), (2, "reverted")]);
    assert_eq!(events[0].1["document"], "board");

    // The request above is never answered.
    let started = std::time::Instant::now();
    for _ in 0..80 {
        assert_eq!(mcp.call("pcb_reload", json!({ "session": id })).await["ok"], true);
    }
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    assert!(mcp.child.try_wait().unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An accepted warning is in the project's journal, whichever name the session is given under.
#[cfg(unix)]
#[tokio::test]
async fn the_journal_keeps_calls_under_both_session_names() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Enough of a kicad-cli to open a file session.
    let cli = dir.join("kicad-cli");
    std::fs::write(&cli, "#!/bin/sh\necho 'Version: 11.0.0, release build'\n").unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let board = dir.join("demo.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20260206) (generator \"pcbnew\"))").unwrap();

    let mut mcp = Mcp::start_with(&["--no-log-file", "--kicad-cli", cli.to_str().unwrap()]).await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": board, "provider": "file" }))
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = &opened["result"]["session_id"];
    for (name, code) in [("session", "drc:silk_overlap"), ("session_id", "drc:silk_over_copper")] {
        let accepted = mcp
            .call("readiness_accept", json!({ name: id, "code": code, "reason": "test" }))
            .await;
        assert_eq!(accepted["ok"], true, "{accepted}");
    }
    let recorded = mcp
        .call("design_readiness", json!({ "board_session_id": id, "record": true }))
        .await;
    assert_eq!(recorded["ok"], true, "{recorded}");

    let text = std::fs::read_to_string(dir.join(".thingsvu/journal.jsonl")).unwrap();
    let entries: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let tools: Vec<_> = entries.iter().map(|e| e["tool"].as_str().unwrap()).collect();
    assert_eq!(
        tools,
        ["readiness_accept", "readiness_accept", "design_readiness"],
        "{text}"
    );
    assert_eq!(&entries[0]["provenance"]["session"], id, "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The demo circuit is in the journal once it is applied, and not when it is only planned. A move
/// says that it was not judged by DRC, not that DRC failed.
#[tokio::test]
async fn live_the_journal_keeps_the_demo_circuit_and_a_move() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("thingsvu-mcp-demo-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call(
            "session_open",
            json!({ "schematic_path": dir.join("demo.kicad_sch"), "create": true }),
        )
        .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = &opened["result"]["session_id"];
    let planned = mcp.call("sch_create_demo_circuit", json!({ "session": id })).await;
    assert_eq!(planned["ok"], true, "{planned}");
    let journal = dir.join(".thingsvu/journal.jsonl");
    assert!(!journal.exists());
    let applied = mcp
        .call(
            "sch_create_demo_circuit",
            json!({ "session": id, "apply": true, "confirm": true, "idempotency_key": "demo-journal-1" }),
        )
        .await;
    assert_eq!(applied["result"]["verified"], true, "{applied}");
    // Closing ends the KiCad started for it, which would otherwise outlive the test.
    let closed = mcp
        .call("session_close", json!({ "session": id, "discard_unsaved": true }))
        .await;
    assert_eq!(closed["ok"], true, "{closed}");

    let board = dir.join("demo.kicad_pcb");
    std::fs::write(
        &board,
        r#"(kicad_pcb (version 20260206) (generator "pcbnew")
  (footprint "Demo:R" (layer "F.Cu") (uuid "11111111-1111-4111-8111-111111111111") (at 100 100)
    (property "Reference" "R1" (at 0 0 0) (layer "F.SilkS") (uuid "22222222-2222-4222-8222-222222222222"))
    (property "Value" "1k" (at 0 0 0) (layer "F.Fab") (uuid "33333333-3333-4333-8333-333333333333"))
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu") (uuid "44444444-4444-4444-8444-444444444444"))))"#,
    )
    .unwrap();
    let opened = mcp.call("pcb_open", json!({ "pcb_path": board })).await;
    assert_eq!(opened["ok"], true, "{opened}");
    let id = &opened["result"]["session_id"];
    let plan = mcp
        .call(
            "pcb_move_plan",
            json!({ "session": id, "moves": [{ "reference": "R1", "dx_mm": 1.0, "dy_mm": 0.0 }] }),
        )
        .await;
    assert_eq!(plan["ok"], true, "{plan}");
    let plan_id = &plan["result"]["plan_id"];
    let moved = mcp
        .call(
            "pcb_apply_plan",
            json!({ "session": id, "plan_id": plan_id, "confirm": true, "idempotency_key": "demo-journal-2" }),
        )
        .await;
    assert_eq!(moved["result"]["verified"], true, "{moved}");
    let closed = mcp
        .call("pcb_close", json!({ "session": id, "discard_unsaved": true }))
        .await;
    assert_eq!(closed["ok"], true, "{closed}");

    let text = std::fs::read_to_string(&journal).unwrap();
    let entries: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let tools: Vec<_> = entries.iter().map(|e| e["tool"].as_str().unwrap()).collect();
    assert_eq!(tools, ["sch_create_demo_circuit", "pcb_apply_plan"], "{text}");
    assert_eq!(entries[0]["verified"], true, "{text}");
    let objects = entries[0]["objects"].as_array().unwrap();
    assert!(
        objects.contains(&json!("R1")) && entries[0]["plan_hash"].is_string(),
        "{text}"
    );
    let why = "DRC before and after: not made for this kind of change";
    assert_eq!(entries[1]["skipped"], json!([why]), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn sha256_of(path: &std::path::Path) -> String {
    use sha2::Digest as _;
    sha2::Sha256::digest(std::fs::read(path).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A plan applied, saved, and checked in one call, on both kinds of schematic session.
#[tokio::test]
async fn live_a_schematic_apply_saves_and_checks() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    for provider in ["file", "headless"] {
        let dir = std::env::temp_dir().join(format!("thingsvu-mcp-apply-save-{provider}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.kicad_sch");
        let mut mcp = Mcp::start().await;
        let opened = mcp
            .call(
                "session_open",
                json!({ "schematic_path": file, "create": true, "provider": provider }),
            )
            .await;
        assert_eq!(opened["ok"], true, "{opened}");
        let id = opened["result"]["session_id"].clone();
        // R1 and R2 share MID; their other ends hang on nets with one pin.
        let circuit = json!({ "schema_version": 1, "name": "divider",
            "components": [
                { "id": "r1", "library_id": "Device:R", "value": "10k", "reference_preference": "R1" },
                { "id": "r2", "library_id": "Device:R", "value": "10k", "reference_preference": "R2" }],
            "nets": [
                { "name": "VIN", "pins": [{ "component_id": "r1", "pin_number": "1" }] },
                { "name": "MID", "pins": [{ "component_id": "r1", "pin_number": "2" }, { "component_id": "r2", "pin_number": "1" }] },
                { "name": "LOW", "pins": [{ "component_id": "r2", "pin_number": "2" }] }] });
        let plan = mcp
            .call("sch_plan_changes", json!({ "session": id, "circuit": circuit }))
            .await;
        assert_eq!(plan["result"]["can_apply"], true, "{plan}");
        let apply = json!({ "session": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
            "idempotency_key": "apply-save-1", "save": true, "check": true });
        let applied = mcp.call("sch_apply_plan", apply.clone()).await;
        println!(
            "APPLY SAVE {provider} {} {}",
            applied["result"]["save"], applied["result"]["check"]
        );
        assert_eq!(applied["result_state"], "done", "{applied}");
        assert_eq!(applied["result"]["save"]["state"], "saved", "{applied}");
        assert_eq!(
            applied["result"]["save"]["sha256"],
            sha256_of(&file).as_str(),
            "{applied}"
        );
        assert!(
            applied["result"]["save"]["changed"].to_string().contains("a.kicad_sch"),
            "{applied}"
        );
        let check = &applied["result"]["check"];
        assert_eq!(
            (&check["state"], &check["known"]),
            (&json!("done"), &json!(0)),
            "{applied}"
        );
        assert!(
            check["new_warnings"].as_u64().unwrap() + check["new_errors"].as_u64().unwrap() > 0,
            "{applied}"
        );

        // The same key again: the same answer, and the file stays as it is.
        let before = sha256_of(&file);
        let again = mcp.call("sch_apply_plan", apply).await;
        assert!(again["warnings"].to_string().contains("replayed"), "{again}");
        assert_eq!(again["result"], applied["result"]);
        assert_eq!(sha256_of(&file), before);

        // A second change that leaves the old findings: they are counted, not listed.
        let id_ = &id;
        let fields = mcp
            .call(
                "sch_set_fields_plan",
                json!({ "session": id_, "edits": [{ "reference": "R1", "fields": { "MPN": "RC0603" } }] }),
            )
            .await;
        assert_eq!(fields["ok"], true, "{fields}");
        let applied = mcp
            .call(
                "sch_apply_plan",
                json!({ "session": id, "plan_id": fields["result"]["plan_id"], "confirm": true,
                        "idempotency_key": "apply-save-2", "check": true }),
            )
            .await;
        let check = &applied["result"]["check"];
        assert_eq!(check["new"], json!([]), "{applied}");
        assert!(check["known"].as_u64().unwrap() > 0, "{applied}");
        assert!(applied["result"].get("save").is_none(), "{applied}");
        mcp.call("session_close", json!({ "session": id, "discard_unsaved": true }))
            .await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The same for a board: a move, which has no DRC of its own, an outline, which has, and an
/// outline that is taken back.
#[tokio::test]
async fn live_a_board_apply_saves_and_checks() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let pcb = board_fixture("apply-save", false);
    let mut mcp = Mcp::start().await;
    let opened = mcp
        .call("pcb_open", json!({ "pcb_path": pcb, "provider": "headless" }))
        .await;
    let id = opened["result"]["session_id"].clone();
    let apply = |plan: &Value, key: &str| {
        json!({ "session": id, "plan_id": plan["result"]["plan_id"], "confirm": true,
                "idempotency_key": format!("board-apply-save-{key}"), "save": true, "check": true })
    };

    let plan = mcp
        .call("pcb_outline_plan", json!({ "session": id, "margin_mm": 8 }))
        .await;
    let call = apply(&plan, "outline");
    let applied = mcp.call("pcb_apply_plan", call.clone()).await;
    println!(
        "BOARD OUTLINE {} {}",
        applied["result"]["save"], applied["result"]["check"]
    );
    assert_eq!(applied["result_state"], "done", "{applied}");
    assert_eq!(
        applied["result"]["save"]["sha256"],
        sha256_of(&pcb).as_str(),
        "{applied}"
    );
    assert_eq!(applied["result"]["check"]["state"], "done", "{applied}");
    assert!(applied["result"]["drc"].get("new_violations").is_none(), "{applied}");
    assert!(applied["result"]["drc"].get("check").is_none(), "{applied}");
    assert!(!applied["result"]["next"].to_string().contains("pcb_save"), "{applied}");
    let again = mcp.call("pcb_apply_plan", call).await;
    assert_eq!(again["ok"], true, "{again}");
    assert!(again["warnings"].to_string().contains("replayed"), "{again}");
    // Another key for a plan that was applied is still refused.
    let other = mcp.call("pcb_apply_plan", apply(&plan, "other")).await;
    assert_eq!(other["error"]["code"], "STALE_PLAN", "{other}");

    let plan = mcp
        .call(
            "pcb_move_plan",
            json!({ "session": id, "moves": [{ "reference": "J1", "dx_mm": 0.5, "dy_mm": 0.0 }] }),
        )
        .await;
    let applied = mcp.call("pcb_apply_plan", apply(&plan, "move")).await;
    println!(
        "BOARD MOVE {} {}",
        applied["result"]["save"], applied["result"]["check"]
    );
    assert_eq!(applied["result"]["check"]["state"], "done", "{applied}");
    assert_eq!(
        applied["result"]["save"]["sha256"],
        sha256_of(&pcb).as_str(),
        "{applied}"
    );
    // Its journal entry has the DRC that was made for the check.
    let journal = std::fs::read_to_string(pcb.parent().unwrap().join(".thingsvu/journal.jsonl")).unwrap();
    let last: Value = serde_json::from_str(journal.lines().last().unwrap()).unwrap();
    assert!(last["skipped"].as_array().is_none_or(|s| s.is_empty()), "{last}");

    let before = sha256_of(&pcb);
    let plan = mcp
        .call(
            "pcb_outline_plan",
            json!({ "session": id, "replace": true, "width_mm": 8, "height_mm": 6 }),
        )
        .await;
    let applied = mcp.call("pcb_apply_plan", apply(&plan, "small")).await;
    assert_eq!(applied["result_state"], "rejected", "{applied}");
    assert_eq!(applied["result"]["save"]["state"], "not_run", "{applied}");
    assert_eq!(applied["result"]["check"]["state"], "not_run", "{applied}");
    assert_eq!(sha256_of(&pcb), before, "a change that was taken back is not saved");
    mcp.call("pcb_close", json!({ "session": id, "discard_unsaved": true }))
        .await;
}

async fn tool_names(mcp: &mut Mcp) -> Vec<String> {
    let tools = mcp.request("tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    tools.iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

/// `--tools`: what is left out is not run either, and a reviewer can write nothing.
#[tokio::test]
async fn groups_of_tools_are_served_alone() {
    let all = tool_names(&mut Mcp::start().await).await;
    let mut covered = std::collections::BTreeSet::new();
    for group in ["schematic", "board", "library"] {
        let mut mcp = Mcp::start_with(&["--tools", group]).await;
        assert!(
            mcp.instructions.starts_with("Only the tools for"),
            "{}",
            mcp.instructions
        );
        let names = tool_names(&mut mcp).await;
        assert!(names.len() < all.len(), "{group}");
        covered.extend(names);
    }
    assert_eq!(covered.len(), all.len(), "every tool is in a group");

    let mut mcp = Mcp::start_with(&["--tools", "review"]).await;
    let names = tool_names(&mut mcp).await;
    assert_eq!(names.len(), 45, "every name in the group is a tool: {names:?}");
    for w in [
        "_plan",
        "_save",
        "_export",
        "_package",
        "_create",
        "_restore",
        "_accept",
        "_set_field",
        "_reload",
    ] {
        assert!(!names.iter().any(|n| n.ends_with(w)), "{w}: {names:?}");
    }
    let named = |w: &&str| ["sch_", "pcb_", "bom_", "session_"].iter().any(|p| w.starts_with(p));
    let words = mcp.instructions.clone();
    for w in words
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(named)
    {
        assert!(
            names.iter().any(|n| n == w),
            "the instructions name {w}, which is not served"
        );
    }
    let refused = mcp
        .request(
            "tools/call",
            json!({ "name": "pcb_save", "arguments": { "session": "x" } }),
        )
        .await;
    assert!(refused.get("error").is_some(), "{refused}");
    let record = mcp
        .call("design_readiness", json!({ "session": "x", "record": true }))
        .await;
    assert_eq!(record["error"]["code"], "READ_ONLY_MODE", "{record}");
    let create = mcp
        .call(
            "session_open",
            json!({ "schematic_path": std::env::temp_dir().join("never.kicad_sch"), "create": true }),
        )
        .await;
    assert_eq!(create["ok"], false, "{create}");

    for wrong in ["reviews", "review,board"] {
        let out = Command::new(env!("CARGO_BIN_EXE_kicad-ai-mcp"))
            .args(["--tools", wrong])
            .stdin(Stdio::null())
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--tools:"), "{wrong}");
    }
}
