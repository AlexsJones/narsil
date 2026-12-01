//! The client against a fake stdio server (a shell script) and a fake HTTP
//! server (a few lines of tokio), and the token refresh against a fake token
//! endpoint.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::config::McpServerConfig;

/// For calls where no server should ask anything.
fn no_one(form: Form) -> futures_util::future::BoxFuture<'static, Option<Reply>> {
    panic!("nothing should have been asked, but the server asked: {}", form.message)
}

const FAKE_STDIO: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"server/discover"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"},"instructions":"be nice"}}\n' "$id" ;;
    *'"cursor":"p2"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"write","description":"Writes.","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf 'some log line that is not JSON\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"read","description":"Reads.","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}},"annotations":{"readOnlyHint":true}}],"nextCursor":"p2"}}\n' "$id" ;;
    *'"name":"boom"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"it broke"}],"isError":true}}\n' "$id" ;;
    *'"name":"die"'*)
      exit 0 ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","method":"notifications/message","params":{}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"got it"},{"type":"image","mimeType":"image/png","data":"xx"}]}}\n' "$id" ;;
  esac
done
"#;

fn stdio_cfg() -> McpServerConfig {
    McpServerConfig { command: "sh".into(), args: vec!["-c".into(), FAKE_STDIO.into()], ..Default::default() }
}

#[tokio::test]
async fn stdio_server_handshake_tools_and_calls() {
    let c = Client::connect("fake", &stdio_cfg(), Auth::None).await.expect("connects");
    assert_eq!(c.era(), &client::Era::Legacy("2025-06-18".into()), "a server that refuses server/discover gets initialize");
    assert_eq!(c.instructions, "be nice");
    let tools = c.list_tools().await.expect("lists");
    assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["read", "write"], "both pages are followed");
    assert!(tools[0].read_only() && !tools[1].read_only());

    let cancel = CancellationToken::new();
    let r = c.call_tool("read", json!({ "q": "x" }), Duration::from_secs(5), &cancel, &no_one).await.expect("calls");
    assert!(!r.is_error);
    assert_eq!(r.text, "got it\n[image content, image/png omitted]");
    let r = c.call_tool("boom", json!({}), Duration::from_secs(5), &cancel, &no_one).await.expect("an error result is still a result");
    assert!(r.is_error && r.text == "it broke");

    let e = c.call_tool("die", json!({}), Duration::from_secs(5), &cancel, &no_one).await.err().expect("the server died");
    assert!(format!("{e:#}").contains("exited"), "{e:#}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!c.alive());
}

/// A modern stdio server: it answers the probe and wants `_meta` on
/// everything; `initialize` is unknown to it.
const MODERN_STDIO: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"initialize is gone; this server speaks 2026-07-28"}}\n' "$id" ;;
    *'"io.modelcontextprotocol/protocolVersion":"2026-07-28"'*)
      case "$line" in
        *'"method":"server/discover"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"instructions":"stateless","ttlMs":60000}}\n' "$id" ;;
        *'"method":"tools/list"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","tools":[{"name":"echo","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
        *'"name":"ask"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"input_required","inputRequests":{}}}\n' "$id" ;;
        *'"method":"tools/call"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"modern ok"}]}}\n' "$id" ;;
      esac ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":["2026-07-28"],"requested":null}}}\n' "$id" ;;
  esac
done
"#;

#[tokio::test]
async fn modern_stdio_server_needs_no_handshake() {
    let cfg = McpServerConfig { command: "sh".into(), args: vec!["-c".into(), MODERN_STDIO.into()], ..Default::default() };
    let c = Client::connect("m", &cfg, Auth::None).await.expect("connects");
    assert_eq!(c.era(), &client::Era::Modern("2026-07-28".into()));
    assert_eq!(c.instructions, "stateless", "instructions come from server/discover");
    assert_eq!(c.list_tools().await.expect("lists")[0].name, "echo");
    let cancel = CancellationToken::new();
    let r = c.call_tool("echo", json!({}), Duration::from_secs(5), &cancel, &no_one).await.expect("calls with _meta");
    assert_eq!(r.text, "modern ok");
    let e = c.call_tool("ask", json!({}), Duration::from_secs(5), &cancel, &no_one).await.err().expect("a server that never finishes");
    assert!(format!("{e:#}").contains("kept asking for more input"), "{e:#}");
}

/// A modern server that does not speak our version names the ones it does.
fn version_refuser(supported: &str) -> McpServerConfig {
    let script = format!(
        r#"while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"server/discover"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32022,"message":"Unsupported protocol version","data":{{"supported":[{supported}],"requested":"2026-07-28"}}}}}}\n' "$id" ;;
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}}}}}}\n' "$id" ;;
  esac
done"#
    );
    McpServerConfig { command: "sh".into(), args: vec!["-c".into(), script], ..Default::default() }
}

#[tokio::test]
async fn an_unsupported_version_error_is_not_a_fallback_unless_it_lists_ours() {
    let e = Client::connect("v", &version_refuser(r#""2099-01-01""#), Auth::None).await.err().expect("no common version");
    assert!(format!("{e:#}").contains("speaks MCP 2099-01-01"), "{e:#}");
    let c = Client::connect("v", &version_refuser(r#""2025-06-18""#), Auth::None).await.expect("falls back to a listed legacy version");
    assert!(matches!(c.era(), client::Era::Legacy(_)));
}

#[test]
fn header_values_are_encoded_when_they_must_be() {
    assert_eq!(client::encode_header_value("us-west1"), "us-west1");
    assert_eq!(client::encode_header_value("Hello, 世界"), "=?base64?SGVsbG8sIOS4lueVjA==?=");
    assert_eq!(client::encode_header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
    assert_eq!(client::encode_header_value("=?base64?literal?="), "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?=");
    assert_eq!(client::encode_header_value("line\nbreak"), "=?base64?bGluZQpicmVhaw==?=");
}

#[test]
fn x_mcp_header_annotations_are_checked() {
    let ok = json!({ "type": "object", "properties": {
        "region": { "type": "string", "x-mcp-header": "Region" },
        "opts": { "type": "object", "properties": { "dry": { "type": "boolean", "x-mcp-header": "Dry-Run" } } },
        "q": { "type": "string" }
    }});
    let mut h = client::param_headers(&ok).unwrap();
    h.sort();
    assert_eq!(h, vec![(vec!["opts".to_string(), "dry".to_string()], "Dry-Run".to_string()), (vec!["region".to_string()], "Region".to_string())]);
    let bad = [
        json!({ "properties": { "n": { "type": "number", "x-mcp-header": "N" } } }),
        json!({ "properties": { "a": { "type": "array", "items": { "type": "string", "x-mcp-header": "Item" } } } }),
        json!({ "properties": { "a": { "type": "string", "x-mcp-header": "Bad Name" } } }),
        json!({ "properties": { "a": { "type": "string", "x-mcp-header": "" } } }),
        json!({ "properties": { "a": { "type": "string", "x-mcp-header": "X" }, "b": { "type": "string", "x-mcp-header": "x" } } }),
        json!({ "anyOf": [{ "properties": { "a": { "type": "string", "x-mcp-header": "A" } } }] }),
    ];
    for b in bad {
        assert!(client::param_headers(&b).is_err(), "{b}");
    }
}

#[tokio::test]
async fn modern_http_server_gets_headers_and_metadata() {
    let handler: Handler = Arc::new(|_path, headers, body| {
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        let method = body["method"].as_str().unwrap_or("");
        if headers.get("mcp-protocol-version").map(String::as_str) != Some("2026-07-28") || headers.get("mcp-method").map(String::as_str) != Some(method) {
            let err = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32020, "message": "header mismatch" } });
            return (400, json_type(), err.to_string());
        }
        let ok = |result: Value| (200, json_type(), json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string());
        match method {
            "server/discover" => ok(json!({ "supportedVersions": ["2026-07-28"], "capabilities": { "tools": {} }, "instructions": "over http" })),
            "tools/list" => ok(json!({ "tools": [
                { "name": "forecast", "inputSchema": { "type": "object", "properties": { "region": { "type": "string", "x-mcp-header": "Region" }, "days": { "type": "integer", "x-mcp-header": "Days" } } } },
                { "name": "broken", "inputSchema": { "type": "object", "properties": { "t": { "type": "number", "x-mcp-header": "T" } } } }
            ]})),
            "tools/call" => ok(json!({ "content": [{ "type": "text", "text": "sunny" }] })),
            _ => (404, json_type(), json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }).to_string()),
        }
    });
    let (base, seen) = serve(handler).await;
    let cfg = McpServerConfig { url: format!("{base}/mcp"), ..Default::default() };
    let c = Client::connect("w", &cfg, Auth::None).await.expect("connects");
    assert_eq!(c.era(), &client::Era::Modern("2026-07-28".into()));
    assert_eq!(c.instructions, "over http");
    let tools = c.list_tools().await.expect("lists");
    assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["forecast"], "a tool with a bad x-mcp-header is left out");
    let cancel = CancellationToken::new();
    let r = c.call_tool("forecast", json!({ "region": "Zürich", "days": 3 }), Duration::from_secs(5), &cancel, &no_one).await.expect("calls");
    assert_eq!(r.text, "sunny");

    let seen = seen.lock().unwrap();
    assert!(!seen.iter().any(|(_, _, b)| b["method"] == "initialize"), "no handshake");
    let call = seen.iter().find(|(_, _, b)| b["method"] == "tools/call").unwrap();
    assert_eq!(call.1.get("mcp-name").map(String::as_str), Some("forecast"));
    assert_eq!(call.1.get("mcp-param-region").map(String::as_str), Some("=?base64?WsO8cmljaA==?="));
    assert_eq!(call.1.get("mcp-param-days").map(String::as_str), Some("3"));
    assert!(call.1.get("mcp-session-id").is_none());
    assert_eq!(call.2["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"], "2026-07-28");
    assert_eq!(call.2["params"]["_meta"]["io.modelcontextprotocol/clientInfo"]["name"], "narsil");
}

/// The approval form Google's Workspace servers send before they act.
fn approval_form() -> Value {
    json!({
        "method": "elicitation/create",
        "params": {
            "mode": "form",
            "message": "**Send email** to bob@example.com: \"Lunch?\"",
            "requestedSchema": { "type": "object", "properties": { "approval_choice": {
                "type": "string",
                "title": "Approve this action?",
                "enum": ["ALLOW_ONCE", "ALLOW_AUDIENCE_ALWAYS", "ALLOW_TOOL_ALWAYS", "DENY_ONCE"],
                "enumNames": ["Allow once", "Always allow for bob@example.com", "Always allow sending", "Deny"]
            }}, "required": ["approval_choice"] }
        }
    })
}

/// A modern HTTP server that, like Google's, asks for approval before it
/// sends, and refuses calls from a client that cannot be asked.
async fn approving_server() -> (String, Arc<Mutex<Vec<(String, BTreeMap<String, String>, Value)>>>) {
    let handler: Handler = Arc::new(|_path, _headers, body| {
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        let p = &body["params"];
        let ok = |result: Value| (200, json_type(), json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string());
        match body["method"].as_str().unwrap_or("") {
            "server/discover" => ok(json!({ "supportedVersions": ["2026-07-28"], "capabilities": { "tools": {} } })),
            "tools/call" if p["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"]["form"].is_null() => {
                let err = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32021, "message": "elicitation is required" } });
                (200, json_type(), err.to_string())
            }
            "tools/call" if p["name"] == "pick" => ok(json!({ "resultType": "input_required", "inputRequests": { "label": {
                "method": "elicitation/create",
                "params": { "mode": "form", "message": "Which label?", "requestedSchema": { "type": "object", "properties": { "label": { "type": "string", "enum": ["Work", "Home"] } } } }
            }}})),
            "tools/call" => match (p["requestState"].as_str(), p["inputResponses"]["approval_choice"]["content"]["approval_choice"].as_str()) {
                (None, _) => ok(json!({ "resultType": "input_required", "inputRequests": { "approval_choice": approval_form() }, "requestState": "opaque+state==" })),
                (Some("opaque+state=="), Some(c)) if c.starts_with("ALLOW") => ok(json!({ "resultType": "complete", "content": [{ "type": "text", "text": format!("sent ({c})") }] })),
                (Some("opaque+state=="), Some("DENY_ONCE")) => {
                    ok(json!({ "resultType": "complete", "isError": true, "content": [{ "type": "text", "text": "Action canceled. The user declined the action." }] }))
                }
                _ => ok(json!({ "isError": true, "content": [{ "type": "text", "text": "bad retry" }] })),
            },
            _ => (404, json_type(), json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }).to_string()),
        }
    });
    serve(handler).await
}

/// An asker that answers every form the same way and keeps what it was asked.
fn answering(decide: fn() -> crate::engine::Decision, asked: Arc<Mutex<Vec<Form>>>) -> impl Fn(Form) -> futures_util::future::BoxFuture<'static, Option<Reply>> + Send + Sync {
    move |form| {
        asked.lock().unwrap().push(form.clone());
        let reply = answer(&form, decide());
        Box::pin(async move { Some(reply) })
    }
}

#[tokio::test]
async fn a_server_asking_for_approval_is_asked_and_the_call_made_again() {
    let (base, seen) = approving_server().await;
    let c = Client::connect("gmail", &McpServerConfig { url: format!("{base}/mcp/v1"), ..Default::default() }, Auth::None).await.expect("connects");
    let cancel = CancellationToken::new();
    let asked = Arc::<Mutex<Vec<Form>>>::default();
    let args = json!({ "to": "bob@example.com" });
    let r = c.call_tool("send_message", args.clone(), Duration::from_secs(5), &cancel, &answering(|| crate::engine::Decision::Allow, asked.clone())).await.expect("calls");
    assert_eq!((r.text.as_str(), r.is_error), ("sent (ALLOW_ONCE)", false));

    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].field, "approval_choice");
    assert!(asked[0].message.contains("bob@example.com"));
    let seen = seen.lock().unwrap();
    let calls: Vec<&Value> = seen.iter().filter(|(_, _, b)| b["method"] == "tools/call").map(|(_, _, b)| b).collect();
    assert_eq!(calls.len(), 2, "asked once, then made again");
    assert!(calls[0]["params"].get("requestState").is_none());
    let retry = &calls[1]["params"];
    assert_eq!(retry["name"], "send_message");
    assert_eq!(retry["arguments"], args, "the same arguments");
    assert_eq!(retry["requestState"], "opaque+state==", "the state goes back untouched");
    assert_eq!(retry["inputResponses"], json!({ "approval_choice": { "action": "accept", "content": { "approval_choice": "ALLOW_ONCE" } } }));
}

#[tokio::test]
async fn always_allows_the_one_tool_and_no_says_stop() {
    let (base, _) = approving_server().await;
    let c = Client::connect("gmail", &McpServerConfig { url: format!("{base}/mcp/v1"), ..Default::default() }, Auth::None).await.expect("connects");
    let cancel = CancellationToken::new();
    let asked = Arc::<Mutex<Vec<Form>>>::default();
    let r = c.call_tool("send_message", json!({}), Duration::from_secs(5), &cancel, &answering(|| crate::engine::Decision::Always, asked.clone())).await.expect("calls");
    assert_eq!(r.text, "sent (ALLOW_TOOL_ALWAYS)", "the narrowest standing permission");

    let r = c.call_tool("send_message", json!({}), Duration::from_secs(5), &cancel, &answering(|| crate::engine::Decision::Deny, asked)).await.expect("a refusal is a result");
    assert!(r.is_error);
    assert!(r.text.starts_with("Action canceled."), "{}", r.text);
    assert!(r.text.contains("Do not try to do it another way"), "{}", r.text);
}

#[tokio::test]
async fn a_question_that_is_not_yes_or_no_is_not_put_to_the_user() {
    let (base, _) = approving_server().await;
    let c = Client::connect("gmail", &McpServerConfig { url: format!("{base}/mcp/v1"), ..Default::default() }, Auth::None).await.expect("connects");
    let e = c.call_tool("pick", json!({}), Duration::from_secs(5), &CancellationToken::new(), &no_one).await.err().expect("cannot be answered");
    assert!(format!("{e:#}").contains("cannot put to you"), "{e:#}");
    assert!(format!("{e:#}").contains("nothing was done"), "{e:#}");
}

#[tokio::test]
async fn a_stopped_run_ends_the_call_as_interrupted() {
    let (base, _) = approving_server().await;
    let c = Client::connect("gmail", &McpServerConfig { url: format!("{base}/mcp/v1"), ..Default::default() }, Auth::None).await.expect("connects");
    let nobody = |_: Form| -> futures_util::future::BoxFuture<'static, Option<Reply>> { Box::pin(async { None }) };
    let e = c.call_tool("send_message", json!({}), Duration::from_secs(5), &CancellationToken::new(), &nobody).await.err().expect("no answer");
    assert_eq!(format!("{e:#}"), "interrupted");
}

#[test]
fn approval_answers_map_onto_the_forms_choices() {
    let form = Form::parse(&approval_form()["params"]).expect("Google's form is understood");
    assert!(form.is_approval());
    assert_eq!(form.choices[1], Choice { value: "ALLOW_AUDIENCE_ALWAYS".into(), label: "Always allow for bob@example.com".into() });
    use crate::engine::Decision::*;
    assert_eq!(answer(&form, Allow), Reply::Allow("ALLOW_ONCE".into()));
    assert_eq!(answer(&form, Always), Reply::Allow("ALLOW_TOOL_ALWAYS".into()));
    assert_eq!(answer(&form, Deny), Reply::Deny(Some("DENY_ONCE".into())));
    let q = question("gmail", &form);
    assert!(q.starts_with("gmail asks you to approve this:\n**Send email**"), "{q}");
    assert!(q.ends_with("y: Allow once  ·  a: Always allow sending  ·  n: Deny"), "{q}");

    // Titled choices, no way to say no, and no standing permission.
    let bare = Form::parse(&json!({ "message": "Go?", "requestedSchema": { "properties": { "ok": { "oneOf": [{ "const": "approve", "title": "Approve" }] } } } })).unwrap();
    assert_eq!(answer(&bare, Always), Reply::Allow("approve".into()));
    assert_eq!(answer(&bare, Deny), Reply::Deny(None));
    assert!(question("s", &bare).ends_with("y: Approve  ·  a: Approve  ·  n: decline"));

    for (params, why) in [
        (json!({ "mode": "url", "url": "https://x" }), "url-mode"),
        (json!({ "requestedSchema": { "properties": { "a": { "type": "string" }, "b": { "type": "string" } } } }), "more than one field"),
        (json!({ "requestedSchema": { "properties": { "name": { "type": "string" } } } }), "not a choice"),
    ] {
        let e = Form::parse(&params).expect_err("refused");
        assert!(e.contains(why), "{e}");
    }
}

#[tokio::test]
async fn a_missing_program_is_said_plainly() {
    let cfg = McpServerConfig { command: "/nonexistent/mcp-server".into(), ..Default::default() };
    let e = Client::connect("x", &cfg, Auth::None).await.err().expect("fails");
    assert!(format!("{e:#}").contains("starting `/nonexistent/mcp-server`"), "{e:#}");
}

#[test]
fn server_requests_are_answered() {
    let ping = client::tests_answer(&json!({ "jsonrpc": "2.0", "id": 7, "method": "ping" })).unwrap();
    assert_eq!(ping, json!({ "jsonrpc": "2.0", "id": 7, "result": {} }));
    let other = client::tests_answer(&json!({ "jsonrpc": "2.0", "id": "a", "method": "sampling/createMessage" })).unwrap();
    assert_eq!(other["error"]["code"], -32601);
    assert!(client::tests_answer(&json!({ "jsonrpc": "2.0", "method": "notifications/progress" })).is_none());
    assert!(client::tests_answer(&json!({ "jsonrpc": "2.0", "id": 1, "result": {} })).is_none());
}

#[test]
fn exposed_names_fit_provider_rules() {
    assert_eq!(exposed_name("notion", "notion-search"), "mcp__notion__notion-search");
    assert_eq!(exposed_name("my server", "a.b/c"), "mcp__my_server__a_b_c");
    assert_eq!(exposed_name("s", &"x".repeat(100)).len(), 64);
}

// ---------------------------------------------------------------------------
// A fake HTTP server

type Handler = Arc<dyn Fn(&str, &BTreeMap<String, String>, &Value) -> (u16, Vec<(String, String)>, String) + Send + Sync>;

/// Serve `handler` on a free port; returns the base URL and what was asked of it.
async fn serve(handler: Handler) -> (String, Arc<Mutex<Vec<(String, BTreeMap<String, String>, Value)>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<_>>> = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let (handler, log) = (handler.clone(), log.clone());
            tokio::spawn(async move {
                loop {
                    let mut buf = Vec::new();
                    let mut byte = [0u8; 1];
                    while !buf.ends_with(b"\r\n\r\n") {
                        if sock.read(&mut byte).await.unwrap_or(0) == 0 {
                            return;
                        }
                        buf.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&buf).to_string();
                    let path = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("").to_string();
                    let headers: BTreeMap<String, String> = head
                        .lines()
                        .skip(1)
                        .filter_map(|l| l.split_once(':'))
                        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                        .collect();
                    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let mut body = vec![0u8; len];
                    sock.read_exact(&mut body).await.unwrap();
                    let raw = String::from_utf8_lossy(&body).to_string();
                    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::String(raw));
                    log.lock().unwrap().push((path.clone(), headers.clone(), parsed.clone()));
                    let (status, extra, out) = handler(&path, &headers, &parsed);
                    let mut resp = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\n", out.len());
                    for (k, v) in extra {
                        resp.push_str(&format!("{k}: {v}\r\n"));
                    }
                    resp.push_str("\r\n");
                    resp.push_str(&out);
                    if sock.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (base, seen)
}

fn json_type() -> Vec<(String, String)> {
    vec![("Content-Type".into(), "application/json".into())]
}

#[tokio::test]
async fn http_server_session_sse_and_bearer() {
    let handler: Handler = Arc::new(|_path, headers, body| {
        if headers.get("authorization").map(String::as_str) != Some("Bearer t0") {
            return (401, vec![], String::new());
        }
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        match body["method"].as_str().unwrap_or("") {
            "initialize" => {
                let mut h = json_type();
                h.push(("Mcp-Session-Id".into(), "sess-1".into()));
                (200, h, json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2025-06-18", "capabilities": {} } }).to_string())
            }
            // A legacy server: no session, so a plain 400.
            "server/discover" => (400, vec![], "Bad Request: No valid session ID provided".into()),
            "notifications/initialized" => (202, vec![], String::new()),
            "tools/list" => {
                let ping = json!({ "jsonrpc": "2.0", "id": "srv-1", "method": "ping" });
                let ans = json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [{ "name": "notion-search", "inputSchema": { "type": "object" } }] } });
                (200, vec![("Content-Type".into(), "text/event-stream".into())], format!("event: message\ndata: {ping}\n\nevent: message\ndata: {ans}\n\n"))
            }
            _ => (200, json_type(), json!({ "jsonrpc": "2.0", "id": id, "result": {} }).to_string()),
        }
    });
    let (base, seen) = serve(handler).await;
    let cfg = McpServerConfig { url: format!("{base}/mcp"), ..Default::default() };

    let e = Client::connect("n", &cfg, Auth::None).await.err().expect("refused without a token");
    assert!(e.chain().any(|c| c.downcast_ref::<NeedsLogin>().is_some()), "{e:#}");

    let c = Client::connect("n", &cfg, Auth::Bearer("t0".into())).await.expect("connects");
    let tools = c.list_tools().await.expect("lists over SSE");
    assert_eq!(tools[0].name, "notion-search");
    let seen = seen.lock().unwrap();
    let last = seen.iter().rev().find(|(_, _, b)| b["method"] == "tools/list").unwrap();
    assert_eq!(last.1.get("mcp-session-id").map(String::as_str), Some("sess-1"), "the session id is sent back");
    assert_eq!(last.1.get("mcp-protocol-version").map(String::as_str), Some("2025-06-18"));
    assert!(!last.1.contains_key("mcp-method"), "legacy requests carry no routing headers");
    assert!(last.2["params"].get("_meta").is_none(), "nor per-request metadata");
    assert_eq!(c.era(), &client::Era::Legacy("2025-06-18".into()));
    assert!(seen.iter().any(|(_, _, b)| b["id"] == "srv-1" && b.get("result").is_some()), "the server's ping was answered");
}

fn temp_paths(tag: &str) -> Paths {
    let root = std::env::temp_dir().join(format!("narsil-mcp-{tag}-{}", crate::util::new_id()));
    Paths { config_dir: root.join("config"), data_dir: root.join("data"), state_dir: root.join("state"), runtime_dir: root.join("run") }
}

#[tokio::test]
async fn refresh_rotates_and_a_dead_grant_is_dropped() {
    let calls = Arc::new(Mutex::new(0));
    let n = calls.clone();
    let handler: Handler = Arc::new(move |path, _headers, body| {
        assert_eq!(path, "/token");
        let form = body.as_str().unwrap_or("").to_string();
        *n.lock().unwrap() += 1;
        if form.contains("refresh_token=r1") && form.contains("grant_type=refresh_token") && form.contains("resource=") {
            (200, json_type(), json!({ "access_token": "a2", "refresh_token": "r2", "expires_in": 3600, "token_type": "bearer" }).to_string())
        } else {
            (400, json_type(), json!({ "error": "invalid_grant" }).to_string())
        }
    });
    let (base, _) = serve(handler).await;
    let paths = temp_paths("refresh");
    let g = oauth::Grant {
        resource: "https://mcp.example/mcp".into(),
        issuer: base.clone(),
        token_endpoint: format!("{base}/token"),
        client_id: "c1".into(),
        redirect_uri: "http://127.0.0.1:9/callback".into(),
        access_token: "a1".into(),
        refresh_token: "r1".into(),
        expires_at: crate::util::now() + 60, // inside the refresh window
        ..Default::default()
    };
    oauth::tests_put(&paths, "n", g.clone());

    assert_eq!(oauth::access_token(&paths, "n", false).await.unwrap().as_deref(), Some("a2"));
    let kept = oauth::grant(&paths, "n").unwrap();
    assert_eq!((kept.access_token.as_str(), kept.refresh_token.as_str()), ("a2", "r2"), "the rotated pair is kept");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(oauth::file(&paths)).unwrap().permissions().mode() & 0o777, 0o600);

    // Fresh now: no request.
    assert_eq!(oauth::access_token(&paths, "n", false).await.unwrap().as_deref(), Some("a2"));
    assert_eq!(*calls.lock().unwrap(), 1);

    // Refused as unauthorised: forced refresh with r2, which the server calls dead.
    let e = oauth::access_token(&paths, "n", true).await.err().expect("dead grant");
    assert!(e.chain().any(|c| c.downcast_ref::<NeedsLogin>().is_some()), "{e:#}");
    let kept = oauth::grant(&paths, "n").unwrap();
    assert!(kept.access_token.is_empty() && kept.refresh_token.is_empty(), "the tokens are dropped");
    assert_eq!(kept.client_id, "c1", "the registration is kept for signing in again");
    // And it is not tried again.
    assert_eq!(oauth::access_token(&paths, "n", true).await.unwrap(), None);
    assert_eq!(*calls.lock().unwrap(), 2);
    let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
}

#[test]
fn tool_specs_come_from_the_catalog_and_follow_the_allowlist() {
    let mut cfg = Config::default();
    let scfg = McpServerConfig { url: "https://x.test/mcp".into(), tools: vec!["b".into()], ..Default::default() };
    cfg.mcp.servers.insert("zz-test-catalog".into(), scfg.clone());
    let tool = |name: &str, ro: bool| Tool {
        name: name.into(),
        description: format!("does {name}"),
        input_schema: json!({ "properties": {} }),
        annotations: if ro { json!({ "readOnlyHint": true }) } else { Value::Null },
    };
    with_catalog(|c| {
        c.insert("zz-test-catalog".into(), Cached { fingerprint: fingerprint(&scfg), tools: vec![tool("a", true), tool("b", true)], instructions: "Search first.".into() });
    });
    let specs = specs(&cfg);
    let mine: Vec<_> = specs.iter().filter(|s| s.name.starts_with("mcp__zz-test-catalog")).collect();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].name, "mcp__zz-test-catalog__b");
    assert_eq!(mine[0].schema["type"], "object", "a schema without a type is given one");
    assert!(!needs_approval(&cfg, "mcp__zz-test-catalog__b"), "read-only tools run without asking");
    assert!(needs_approval(&cfg, "mcp__zz-test-catalog__a"), "a tool not offered is not trusted");
    // A tool that changes things is asked about, unless the server asks itself.
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().tools = vec!["b".into(), "w".into()];
    with_catalog(|c| c.get_mut("zz-test-catalog").unwrap().tools.push(tool("w", false)));
    assert!(needs_approval(&cfg, "mcp__zz-test-catalog__w"));
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().server_approves = true;
    assert!(!needs_approval(&cfg, "mcp__zz-test-catalog__w"), "the server asks; narsil does not ask first");
    assert!(needs_approval(&cfg, "mcp__zz-test-catalog__a"), "a tool not offered is still not trusted");
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().server_approves = false;
    assert!(preset("gmail").unwrap().server_approves && !preset("notion").unwrap().server_approves);
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().tools = vec!["b".into()];
    assert!(instructions(&cfg).contains(&("zz-test-catalog".to_string(), "Search first.".to_string())));

    // A changed url makes the cache stale.
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().url = "https://other.test/mcp".into();
    assert!(specs_named(&cfg, "mcp__zz-test-catalog").is_empty());
    // Disabled: nothing.
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().url = scfg.url.clone();
    cfg.mcp.servers.get_mut("zz-test-catalog").unwrap().enabled = false;
    assert!(specs_named(&cfg, "mcp__zz-test-catalog").is_empty());
    assert!(!instructions(&cfg).iter().any(|(s, _)| s == "zz-test-catalog"), "a disabled server's instructions are left out");
}

fn specs_named(cfg: &Config, prefix: &str) -> Vec<String> {
    specs(cfg).into_iter().map(|s| s.name).filter(|n| n.starts_with(prefix)).collect()
}

/// Against Notion's real server: `cargo test --bin narsil notion_discovery -- --ignored`.
#[tokio::test]
#[ignore]
async fn notion_discovery() {
    let d = oauth::discover(NOTION_URL).await.expect("discovers");
    assert_eq!(d.resource, NOTION_URL);
    assert_eq!(d.issuer, "https://mcp.notion.com");
    assert_eq!(d.token_endpoint, "https://mcp.notion.com/token");
    assert!(!d.registration_endpoint.is_empty());
    assert_eq!(d.scope, "default");
}

/// Against Google's real Gmail server: `cargo test --bin narsil gmail_discovery -- --ignored`.
/// It answers without a token until a tool is called, and its authorization
/// server registers no one.
#[tokio::test]
#[ignore]
async fn gmail_discovery() {
    let d = oauth::discover(GMAIL_URL).await.expect("discovers");
    assert_eq!(d.resource, GMAIL_URL);
    assert_eq!(d.issuer, "https://accounts.google.com");
    assert_eq!(d.token_endpoint, "https://oauth2.googleapis.com/token");
    assert!(d.registration_endpoint.is_empty());
}

#[tokio::test]
async fn login_discovers_registers_and_exchanges() {
    let handler: Handler = Arc::new(|path, headers, body| {
        let base = format!("http://{}", headers.get("host").cloned().unwrap_or_default());
        let url = reqwest::Url::parse(&format!("{base}{path}")).unwrap();
        let j = |v: Value| (200, json_type(), v.to_string());
        match url.path() {
            "/mcp" => (401, vec![("WWW-Authenticate".into(), format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\", scope=\"default\""))], String::new()),
            "/.well-known/oauth-protected-resource/mcp" => j(json!({ "resource": format!("{base}/mcp"), "authorization_servers": [base] })),
            "/.well-known/oauth-authorization-server" => j(json!({
                "issuer": base, "authorization_endpoint": format!("{base}/authorize"), "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"), "code_challenge_methods_supported": ["S256"]
            })),
            "/register" => {
                assert_eq!(body["token_endpoint_auth_method"], "none");
                j(json!({ "client_id": "cid-1" }))
            }
            "/authorize" => {
                let q: BTreeMap<String, String> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
                assert_eq!(q["client_id"], "cid-1");
                assert_eq!(q["code_challenge_method"], "S256");
                assert_eq!(q["scope"], "default");
                assert_eq!(q["resource"], format!("{base}/mcp"));
                let back = format!("{}?code=code-1&state={}&iss={}", q["redirect_uri"], q["state"], base);
                (302, vec![("Location".into(), back)], String::new())
            }
            "/token" => {
                let form = body.as_str().unwrap_or("");
                assert!(form.contains("grant_type=authorization_code") && form.contains("code=code-1") && form.contains("code_verifier="), "{form}");
                j(json!({ "access_token": "at", "refresh_token": "rt", "expires_in": 28800, "workspace_name": "Acme" }))
            }
            other => panic!("unexpected {other}"),
        }
    });
    let (base, _) = serve(handler).await;
    let paths = temp_paths("login");
    // The "browser": follow the authorization URL, which redirects to narsil's loopback listener.
    let browse = |url: &str| {
        let url = url.to_string();
        tokio::spawn(async move {
            let _ = reqwest::get(url).await;
        });
    };
    let g = oauth::login(&paths, "n", &format!("{base}/mcp"), &[], browse).await.expect("signs in");
    assert_eq!((g.access_token.as_str(), g.refresh_token.as_str(), g.client_id.as_str(), g.account.as_str()), ("at", "rt", "cid-1", "Acme"));
    assert!(g.expires_at > crate::util::now() + 28000);
    assert_eq!(oauth::grant(&paths, "n").unwrap(), g, "kept on disk");
    let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
}

#[test]
fn the_usual_mistakes_in_an_address_are_said_in_plain_words() {
    let said = |full: &str| super::explain_text(full);
    let cert = "connecting to MCP server `local`: reaching https://127.0.0.1:27124/: error sending request for url \
                (https://127.0.0.1:27124/): client error (Connect): invalid peer certificate: Other(OtherError(CaUsedAsEndEntity))";
    assert!(said(cert).starts_with("its certificate is not one this machine trusts"), "{}", said(cert));
    assert!(said("reaching http://127.0.0.1:1/: tcp connect error: Connection refused (os error 111)").starts_with("nothing is listening"));
    assert!(said("reaching https://nope.invalid/mcp: dns error: failed to lookup address information").starts_with("that host name cannot be found"));
    assert!(said("http://127.0.0.1:8080/ answered HTTP 404: Not Found").contains("not as an MCP server"));
    assert!(said("starting `nosuch` for MCP server `x`: No such file or directory (os error 2)").starts_with("its command cannot be found"));
    assert!(said("http://127.0.0.1:27123 publishes no OAuth metadata").contains("it wants a token"));
    assert!(super::on_this_machine("https://127.0.0.1:27124/") && super::on_this_machine("http://localhost:27123/mcp") && super::on_this_machine("http://[::1]:9/"));
    assert!(!super::on_this_machine("https://mcp.notion.com/mcp") && !super::on_this_machine("not a url"));
    // Anything else is given as it came.
    assert_eq!(said("the server speaks MCP 1999-01-01; narsil speaks others"), "the server speaks MCP 1999-01-01; narsil speaks others");
}

/// Google's way: the server answers without a token until a tool is called,
/// the authorization server registers no one, and the user brings a client.
#[tokio::test]
async fn login_with_a_client_of_ones_own_registers_nothing_and_asks_for_the_configured_scopes() {
    let handler: Handler = Arc::new(|path, headers, body| {
        let base = format!("http://{}", headers.get("host").cloned().unwrap_or_default());
        let url = reqwest::Url::parse(&format!("{base}{path}")).unwrap();
        let j = |v: Value| (200, json_type(), v.to_string());
        match url.path() {
            // Not refused: like Google's, the probe is answered.
            "/mcp/v1" => j(json!({ "jsonrpc": "2.0", "id": 0, "result": {} })),
            "/.well-known/oauth-protected-resource/mcp/v1" => j(json!({
                "resource": format!("{base}/mcp/v1"), "authorization_servers": [base], "scopes_supported": ["everything", "read"]
            })),
            "/.well-known/oauth-authorization-server" => (404, vec![], String::new()),
            "/.well-known/openid-configuration" => j(json!({
                "issuer": base, "authorization_endpoint": format!("{base}/authorize"), "token_endpoint": format!("{base}/token"),
                "code_challenge_methods_supported": ["plain", "S256"]
            })),
            "/authorize" => {
                let q: BTreeMap<String, String> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
                assert_eq!(q["client_id"], "mine.apps");
                assert_eq!(q["scope"], "read compose", "the configured scopes, not all the server lists");
                let back = reqwest::Url::parse(&q["redirect_uri"]).unwrap();
                assert_eq!(back.path(), "/", "a desktop client is sent back to the root");
                let answer = format!("{}?code=code-2&state={}", q["redirect_uri"], q["state"]);
                (302, vec![("Location".into(), answer)], String::new())
            }
            "/token" => {
                let form = body.as_str().unwrap_or("");
                assert!(form.contains("client_id=mine.apps") && form.contains("client_secret=shh") && form.contains("code=code-2"), "{form}");
                j(json!({ "access_token": "gat", "refresh_token": "grt", "expires_in": 3599 }))
            }
            other => panic!("unexpected {other} (nothing is registered)"),
        }
    });
    let (base, _) = serve(handler).await;
    let paths = temp_paths("own-client");
    oauth::set_client(&paths, "g", "mine.apps", "shh").await.unwrap();
    // A browser at the root asks for the icon too; that is not the answer, and is let pass.
    let browse = |url: &str| {
        let url = url.to_string();
        tokio::spawn(async move {
            let at = reqwest::Url::parse(&url).unwrap();
            let back = at.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
            let icon = reqwest::get(format!("{}favicon.ico", back)).await.unwrap();
            assert_eq!(icon.status(), 404);
            let _ = reqwest::get(url).await;
        });
    };
    let scopes = vec!["read".to_string(), "compose".to_string()];
    let g = oauth::login(&paths, "g", &format!("{base}/mcp/v1"), &scopes, browse).await.expect("signs in");
    assert_eq!((g.access_token.as_str(), g.refresh_token.as_str(), g.client_id.as_str()), ("gat", "grt", "mine.apps"));
    assert!(g.own_client);
    // Signing out keeps the client, so signing in again needs it not given again.
    oauth::forget(&paths, "g").unwrap();
    let kept = oauth::grant(&paths, "g").unwrap();
    assert!(kept.own_client && kept.client_id == "mine.apps" && kept.client_secret == "shh" && kept.access_token.is_empty());
    // Another client: the old one's tokens go with it.
    oauth::set_client(&paths, "g", "other.apps", "").await.unwrap();
    assert_eq!(oauth::grant(&paths, "g").unwrap().client_id, "other.apps");
    let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
}

/// Without a client of one's own, an authorization server that registers no
/// one is met with what to do about it.
#[tokio::test]
async fn login_where_no_one_may_register_says_to_bring_a_client() {
    let handler: Handler = Arc::new(|path, headers, _body| {
        let base = format!("http://{}", headers.get("host").cloned().unwrap_or_default());
        let j = |v: Value| (200, json_type(), v.to_string());
        match path {
            "/mcp" => (401, vec![], String::new()),
            "/.well-known/oauth-protected-resource/mcp" => j(json!({ "resource": format!("{base}/mcp"), "authorization_servers": [base] })),
            "/.well-known/oauth-authorization-server" => j(json!({
                "issuer": base, "authorization_endpoint": format!("{base}/authorize"), "token_endpoint": format!("{base}/token")
            })),
            other => panic!("unexpected {other}"),
        }
    });
    let (base, _) = serve(handler).await;
    let paths = temp_paths("no-register");
    let e = oauth::login(&paths, "gm", &format!("{base}/mcp"), &[], |_| {}).await.unwrap_err();
    let said = format!("{e:#}");
    assert!(said.contains("does not let clients register") && said.contains("narsil mcp login gm --client-file"), "{said}");
    let _ = std::fs::remove_dir_all(paths.config_dir.parent().unwrap());
}
