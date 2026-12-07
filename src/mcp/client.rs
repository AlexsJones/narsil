//! A Model Context Protocol client: JSON-RPC 2.0 over a child process's
//! stdin/stdout (stdio) or over HTTP POSTs (Streamable HTTP).
//!
//! It speaks two eras of the protocol. The modern one (2026-07-28) has no
//! handshake: the client probes with `server/discover`, then every request
//! carries the protocol version, client info and capabilities in
//! `params._meta`, and over HTTP also in `MCP-Protocol-Version`, `Mcp-Method`
//! and `Mcp-Name` headers. A server that does not understand the probe is
//! legacy and gets the 2025-06-18 `initialize` handshake instead, which is
//! what older stdio servers and most hosted servers still speak.

use std::collections::HashMap;
use std::process::Stdio as PipeMode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{Mutex, oneshot};
use tokio_util::sync::CancellationToken;

use crate::config::{McpServerConfig, Paths};
use crate::provider::sse::SseDecoder;

/// The stateless revision, tried first.
pub const MODERN_VERSION: &str = "2026-07-28";
/// The handshake revision, for servers that do not know `server/discover`.
pub const LEGACY_VERSION: &str = "2025-06-18";

/// How long a stdio server gets to answer the `server/discover` probe
/// before it is taken to be a legacy server that ignores unknown requests.
const STDIO_PROBE: Duration = Duration::from_secs(10);

/// Error codes only a modern server sends.
const HEADER_MISMATCH: i64 = -32020;
const MISSING_CAPABILITY: i64 = -32021;
const UNSUPPORTED_VERSION: i64 = -32022;

/// Which revision a connection speaks.
#[derive(Clone, Debug, PartialEq)]
pub enum Era {
    /// Stateless, with this version in every request.
    Modern(String),
    /// After an `initialize` handshake that settled on this version.
    Legacy(String),
}

impl Era {
    pub fn version(&self) -> &str {
        match self {
            Era::Modern(v) | Era::Legacy(v) => v,
        }
    }
}

/// A JSON-RPC error the server answered with.
#[derive(Debug)]
pub struct RpcError {
    /// What was refused, for the message.
    pub what: String,
    pub code: i64,
    pub message: String,
    pub data: Value,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} (code {})", self.what, self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

impl RpcError {
    fn from_reply(what: String, err: &Value) -> RpcError {
        RpcError {
            what,
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string(),
            data: err.get("data").cloned().unwrap_or(Value::Null),
        }
    }

    /// Only a modern server would send this.
    fn is_modern(&self) -> bool {
        matches!(self.code, HEADER_MISMATCH | MISSING_CAPABILITY | UNSUPPORTED_VERSION)
    }
}

/// The JSON-RPC error somewhere in an error's chain.
pub fn rpc_error(e: &anyhow::Error) -> Option<&RpcError> {
    e.chain().find_map(|c| c.downcast_ref::<RpcError>())
}

/// How a remote server's requests are authorised.
#[derive(Clone)]
pub enum Auth {
    None,
    /// A fixed bearer token (from `bearer_env`).
    Bearer(String),
    /// OAuth tokens kept by narsil, refreshed as needed.
    OAuth { paths: Paths, server: String },
}

/// A tool as the server describes it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Value,
    #[serde(default)]
    pub annotations: Value,
}

impl Tool {
    /// The server says the tool changes nothing.
    pub fn read_only(&self) -> bool {
        self.annotations.get("readOnlyHint").and_then(Value::as_bool) == Some(true)
    }
}

/// What a tool call returned.
pub struct CallResult {
    pub text: String,
    pub is_error: bool,
    /// The tool's `structuredContent`, as it gave it: what a pack's view is drawn from.
    pub structured: Option<Value>,
}

/// How many times one tool call may come back asking for more input.
const MAX_ROUNDS: usize = 8;

/// A question a server puts to the user before it finishes a call (form
/// elicitation, as Google's Workspace servers do to approve each action).
/// narsil can only ask for one choice from a list.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    /// What the server says, in Markdown.
    pub message: String,
    /// The form's one field.
    pub field: String,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// Puts a server's form to the user; None when no one answered (the run
/// was stopped). Boxed, as an async closure's future cannot be shown to be
/// `Send` for every lifetime.
pub type Ask<'r, 'f> = &'r (dyn Fn(Form) -> futures_util::future::BoxFuture<'f, Option<Reply>> + Send + Sync);

/// How the user answered a form.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// Go ahead, with this choice.
    Allow(String),
    /// No: with the form's own choice for saying no, or else by declining.
    Deny(Option<String>),
}

impl Form {
    /// The form in an `elicitation/create` request, or why narsil cannot
    /// fill it.
    pub fn parse(params: &Value) -> std::result::Result<Form, String> {
        let mode = params.get("mode").and_then(Value::as_str).unwrap_or("form");
        if mode != "form" {
            return Err(format!("a {mode}-mode question"));
        }
        let message = params.get("message").and_then(Value::as_str).unwrap_or("").to_string();
        let props = params.pointer("/requestedSchema/properties").and_then(Value::as_object);
        let Some((field, prop)) = props.filter(|p| p.len() == 1).and_then(|p| p.iter().next()) else {
            return Err("a form with more than one field".into());
        };
        let mut choices = Vec::new();
        if let Some(values) = prop.get("enum").and_then(Value::as_array) {
            let names = prop.get("enumNames").and_then(Value::as_array);
            for (i, v) in values.iter().enumerate() {
                let Some(value) = v.as_str() else { return Err("a choice that is not text".into()) };
                let label = names.and_then(|n| n.get(i)).and_then(Value::as_str).unwrap_or(value);
                choices.push(Choice { value: value.into(), label: label.into() });
            }
        } else if let Some(options) = prop.get("oneOf").or_else(|| prop.get("anyOf")).and_then(Value::as_array) {
            for o in options {
                let Some(value) = o.get("const").and_then(Value::as_str) else { return Err("a choice that is not text".into()) };
                let label = o.get("title").and_then(Value::as_str).unwrap_or(value);
                choices.push(Choice { value: value.into(), label: label.into() });
            }
        }
        if choices.is_empty() {
            return Err(format!("a form asking for `{field}`, which is not a choice from a list"));
        }
        Ok(Form { message, field: field.clone(), choices })
    }

    /// Whether the form can be put to the user as yes, always or no: one
    /// of its choices says yes.
    pub fn is_approval(&self) -> bool {
        self.choices.iter().any(|c| says_yes(&c.value))
    }
}

fn words(v: &str) -> impl Iterator<Item = String> + '_ {
    v.split(|c: char| !c.is_ascii_alphanumeric()).map(|w| w.to_ascii_uppercase())
}

/// A choice's value says go ahead (`ALLOW_ONCE`, `approve`, ...).
pub fn says_yes(v: &str) -> bool {
    !says_no(v) && words(v).any(|w| matches!(w.as_str(), "ALLOW" | "APPROVE" | "ACCEPT" | "YES" | "CONFIRM" | "PROCEED"))
}

/// A choice's value says do not (`DENY_ONCE`, `reject`, ...).
pub fn says_no(v: &str) -> bool {
    words(v).any(|w| matches!(w.as_str(), "DENY" | "DECLINE" | "REJECT" | "NO" | "CANCEL"))
}

/// Arguments a tool wants mirrored into headers: the path to the value
/// in the arguments, and the header name after `Mcp-Param-`.
type ParamHeaders = Vec<(Vec<String>, String)>;

pub struct Client {
    pub server: String,
    transport: Transport,
    next_id: AtomicI64,
    pub instructions: String,
    era: Era,
    /// Per tool, from the last `tools/list` (modern HTTP only).
    param_headers: std::sync::Mutex<HashMap<String, ParamHeaders>>,
}

enum Transport {
    Stdio(Stdio),
    Http(Http),
}

impl Client {
    /// Connect and settle which revision the server speaks.
    pub async fn connect(server: &str, cfg: &McpServerConfig, auth: Auth) -> Result<Client> {
        let transport = if !cfg.url.is_empty() {
            Transport::Http(Http::new(cfg, auth)?)
        } else if !cfg.command.is_empty() {
            Transport::Stdio(Stdio::spawn(server, cfg)?)
        } else {
            bail!("MCP server `{server}` has neither a url nor a command");
        };
        let mut client = Client {
            server: server.to_string(),
            transport,
            next_id: AtomicI64::new(1),
            instructions: String::new(),
            era: Era::Modern(MODERN_VERSION.to_string()),
            param_headers: Default::default(),
        };
        client.handshake().await.with_context(|| format!("connecting to MCP server `{server}`"))?;
        Ok(client)
    }

    pub fn era(&self) -> &Era {
        &self.era
    }

    fn is_http(&self) -> bool {
        matches!(self.transport, Transport::Http(_))
    }

    /// Probe with `server/discover`; fall back to `initialize` on anything
    /// but an answer or an error only a modern server sends.
    async fn handshake(&mut self) -> Result<()> {
        if let Transport::Http(h) = &self.transport {
            *h.version.lock().await = Some(MODERN_VERSION.to_string());
        }
        let probe = if self.is_http() { Duration::from_secs(60) } else { STDIO_PROBE };
        let legacy_ok = |versions: &[String]| versions.iter().any(|v| v.as_str() <= LEGACY_VERSION || v.starts_with("2025-"));
        match self.request("server/discover", json!({}), probe, None, &[]).await {
            Ok(found) => {
                let versions = string_list(found.get("supportedVersions"));
                if versions.iter().any(|v| v == MODERN_VERSION) {
                    self.instructions = found.get("instructions").and_then(Value::as_str).unwrap_or("").to_string();
                    return Ok(());
                }
                if !versions.is_empty() && !legacy_ok(&versions) {
                    bail!("the server speaks MCP {}; narsil speaks {MODERN_VERSION} and {LEGACY_VERSION}", versions.join(", "));
                }
                // An answer without a version narsil knows: a legacy server
                // that answers anything, or one that lists only old versions.
            }
            Err(e) if e.chain().any(|c| c.downcast_ref::<super::NeedsLogin>().is_some()) => return Err(e),
            Err(e) => match rpc_error(&e) {
                Some(r) if r.code == UNSUPPORTED_VERSION => {
                    let versions = string_list(r.data.get("supported"));
                    if !legacy_ok(&versions) {
                        bail!("the server speaks MCP {}; narsil speaks {MODERN_VERSION} and {LEGACY_VERSION}", versions.join(", "));
                    }
                }
                Some(r) if r.is_modern() => return Err(e),
                _ => tracing::debug!(server = %self.server, "no answer to server/discover, so a legacy server: {e:#}"),
            },
        }
        self.era = Era::Legacy(LEGACY_VERSION.to_string());
        if let Transport::Http(h) = &self.transport {
            *h.version.lock().await = None;
            *h.session.lock().await = None;
        }
        let init = self.initialize().await?;
        self.instructions = init.get("instructions").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(v) = init.get("protocolVersion").and_then(Value::as_str) {
            self.era = Era::Legacy(v.to_string());
        }
        Ok(())
    }

    async fn initialize(&self) -> Result<Value> {
        let params = json!({
            "protocolVersion": LEGACY_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "narsil", "version": env!("CARGO_PKG_VERSION") }
        });
        let result = self.request("initialize", params, Duration::from_secs(60), None, &[]).await?;
        if let Transport::Http(h) = &self.transport {
            if let Some(v) = result.get("protocolVersion").and_then(Value::as_str) {
                *h.version.lock().await = Some(v.to_string());
            }
        }
        self.notify("notifications/initialized", json!({})).await?;
        Ok(result)
    }

    /// Whether the connection can still be used (a stdio server may have exited).
    pub fn alive(&self) -> bool {
        match &self.transport {
            Transport::Stdio(s) => !s.dead.load(Ordering::Relaxed),
            Transport::Http(_) => true,
        }
    }

    /// Every tool the server offers, following pages. Over modern HTTP, a
    /// tool whose `x-mcp-header` annotations are invalid is left out, as
    /// the protocol requires.
    pub async fn list_tools(&self) -> Result<Vec<Tool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..100 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.request("tools/list", params, Duration::from_secs(60), None, &[]).await?;
            for t in result.get("tools").and_then(Value::as_array).into_iter().flatten() {
                tools.push(serde_json::from_value::<Tool>(t.clone()).context("a tool in tools/list")?);
            }
            cursor = result.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty()).map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        if self.is_http() && matches!(self.era, Era::Modern(_)) {
            let mut map = HashMap::new();
            tools.retain(|t| match param_headers(&t.input_schema) {
                Ok(h) => {
                    if !h.is_empty() {
                        map.insert(t.name.clone(), h);
                    }
                    true
                }
                Err(why) => {
                    tracing::warn!(server = %self.server, tool = %t.name, "leaving out a tool with a bad x-mcp-header: {why}");
                    false
                }
            });
            *self.param_headers.lock().unwrap() = map;
        }
        Ok(tools)
    }

    /// Call a tool. A modern server may come back asking the user something
    /// first (`resultType: input_required`): each form goes to `ask`, and
    /// the call is made again with the answers and the server's state.
    /// `ask` answering None means the user was not there to answer (the
    /// run was stopped), and the call ends as interrupted.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        timeout: Duration,
        cancel: &CancellationToken,
        ask: Ask<'_, '_>,
    ) -> Result<CallResult> {
        let mut params = json!({ "name": name, "arguments": arguments });
        let mut refused = false;
        for _ in 0..MAX_ROUNDS {
            let result = match self.request("tools/call", params.clone(), timeout, Some(cancel), &self.headers_for(name, &arguments)).await {
                // The server's idea of the tool's headers differs from ours:
                // learn them again and try once more.
                Err(e) if rpc_error(&e).is_some_and(|r| r.code == HEADER_MISMATCH) && self.is_http() => {
                    self.list_tools().await?;
                    self.request("tools/call", params.clone(), timeout, Some(cancel), &self.headers_for(name, &arguments)).await?
                }
                r => r?,
            };
            if result.get("resultType").and_then(Value::as_str) != Some("input_required") {
                let mut out = render_result(&result);
                if refused {
                    out.is_error = true;
                    out.text = format!(
                        "{}\n\n[narsil] The user said no when `{}` asked to approve this. Do not try to do it another way; tell them it was not done and ask what they want instead.",
                        out.text.trim_end(),
                        self.server
                    );
                }
                return Ok(out);
            }
            let mut responses = serde_json::Map::new();
            for (key, req) in result.get("inputRequests").and_then(Value::as_object).into_iter().flatten() {
                let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                if method != "elicitation/create" {
                    bail!("MCP server `{}` asked for {method} before finishing {name}, which narsil cannot answer", self.server);
                }
                let form = Form::parse(req.get("params").unwrap_or(&Value::Null)).map_err(|why| {
                    anyhow!("MCP server `{}` asked a question narsil cannot put to you ({why}) before finishing {name}; nothing was done", self.server)
                })?;
                if !form.is_approval() {
                    bail!(
                        "MCP server `{}` asked a question narsil cannot put to you (a choice that is not yes or no: {}) before finishing {name}; nothing was done",
                        self.server,
                        form.message.trim()
                    );
                }
                let field = form.field.clone();
                let answer = match ask(form).await {
                    None => bail!("interrupted"),
                    Some(Reply::Allow(v)) => json!({ "action": "accept", "content": { field: v } }),
                    Some(Reply::Deny(Some(v))) => {
                        refused = true;
                        json!({ "action": "accept", "content": { field: v } })
                    }
                    Some(Reply::Deny(None)) => {
                        refused = true;
                        json!({ "action": "decline" })
                    }
                };
                responses.insert(key.clone(), answer);
            }
            // The state goes back exactly as it came, and only the answers
            // to this round's questions with it.
            let p = params.as_object_mut().expect("params are an object");
            p.remove("requestState");
            if let Some(state) = result.get("requestState").and_then(Value::as_str) {
                p.insert("requestState".into(), json!(state));
            }
            p.insert("inputResponses".into(), Value::Object(responses));
        }
        bail!("MCP server `{}` kept asking for more input to finish {name}; gave up after {MAX_ROUNDS} rounds", self.server)
    }

    /// The `Mcp-Param-*` headers for a call, from the tool's annotations.
    fn headers_for(&self, tool: &str, arguments: &Value) -> Vec<(String, String)> {
        let map = self.param_headers.lock().unwrap();
        let Some(wanted) = map.get(tool) else { return Vec::new() };
        let mut out = Vec::new();
        for (path, header) in wanted {
            let text = match path.iter().try_fold(arguments, |v, k| v.get(k)) {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Bool(b)) => b.to_string(),
                Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.to_string(),
                _ => continue,
            };
            out.push((format!("Mcp-Param-{header}"), encode_header_value(&text)));
        }
        out
    }

    async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": self.with_meta(params) });
        match &self.transport {
            Transport::Stdio(s) => s.send(&msg).await,
            Transport::Http(h) => h.post(&msg, &[], Duration::from_secs(30)).await.map(|_| ()),
        }
    }

    /// Params with the per-request metadata a modern server needs.
    fn with_meta(&self, params: Value) -> Value {
        let Era::Modern(version) = &self.era else { return params };
        let mut params = match params {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let meta = params.entry("_meta").or_insert_with(|| json!({}));
        if let Some(m) = meta.as_object_mut() {
            m.insert("io.modelcontextprotocol/protocolVersion".into(), json!(version));
            m.insert("io.modelcontextprotocol/clientInfo".into(), json!({ "name": "narsil", "version": env!("CARGO_PKG_VERSION") }));
            // Forms are answered on tools/call (see `call_tool`).
            m.insert("io.modelcontextprotocol/clientCapabilities".into(), json!({ "elicitation": { "form": {} } }));
        }
        Value::Object(params)
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration, cancel: Option<&CancellationToken>, headers: &[(String, String)]) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": self.with_meta(params) });
        let work = async {
            match &self.transport {
                Transport::Stdio(s) => s.call(id, &msg).await,
                Transport::Http(h) => h.call(id, &msg, headers, timeout).await,
            }
        };
        let never = CancellationToken::new();
        let cancel = cancel.unwrap_or(&never);
        let reply = tokio::select! {
            r = tokio::time::timeout(timeout, work) => match r {
                Ok(r) => r?,
                Err(_) => {
                    self.cancelled(id, "timed out").await;
                    bail!("MCP server `{}` did not answer {method} within {}s", self.server, timeout.as_secs());
                }
            },
            _ = cancel.cancelled() => {
                self.cancelled(id, "interrupted by the user").await;
                bail!("interrupted");
            }
        };
        if let Some(err) = reply.get("error") {
            return Err(RpcError::from_reply(format!("MCP server `{}` refused {method}", self.server), err).into());
        }
        let result = reply.get("result").cloned().unwrap_or(Value::Null);
        if matches!(self.era, Era::Modern(_)) {
            match result.get("resultType").and_then(Value::as_str) {
                None | Some("complete") => {}
                Some("input_required") if method == "tools/call" => {}
                Some("input_required") => bail!("MCP server `{}` needs more input to finish {method}, which narsil does not support yet", self.server),
                Some(other) => bail!("MCP server `{}` answered {method} with an unknown resultType `{other}`", self.server),
            }
        }
        Ok(result)
    }

    async fn cancelled(&self, id: i64, reason: &str) {
        match &self.transport {
            Transport::Stdio(s) => {
                s.pending.lock().await.remove(&id);
            }
            // Over modern HTTP, dropping the response stream is the cancel.
            Transport::Http(_) if matches!(self.era, Era::Modern(_)) => return,
            Transport::Http(_) => {}
        }
        let _ = self.notify("notifications/cancelled", json!({ "requestId": id, "reason": reason })).await;
    }
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// The `x-mcp-header` annotations in a tool's input schema. They must sit
/// on primitive properties reached through `properties` alone, and name
/// distinct, valid header tokens; anything else is an error.
pub fn param_headers(schema: &Value) -> std::result::Result<ParamHeaders, String> {
    fn walk(schema: &Value, path: &mut Vec<String>, under_properties: bool, out: &mut ParamHeaders) -> std::result::Result<(), String> {
        let Some(obj) = schema.as_object() else { return Ok(()) };
        if let Some(h) = obj.get("x-mcp-header") {
            let name = h.as_str().ok_or("x-mcp-header is not a string")?;
            if !under_properties || path.is_empty() {
                return Err(format!("x-mcp-header `{name}` is not on a property"));
            }
            if name.is_empty() || !name.bytes().all(is_token_char) {
                return Err(format!("x-mcp-header `{name}` is not a valid header name"));
            }
            match obj.get("type").and_then(Value::as_str) {
                Some("string" | "integer" | "boolean") => {}
                other => return Err(format!("x-mcp-header `{name}` is on a {} property", other.unwrap_or("untyped"))),
            }
            out.push((path.clone(), name.to_string()));
        }
        for (key, sub) in obj {
            match key.as_str() {
                "properties" => {
                    for (prop, s) in sub.as_object().into_iter().flatten() {
                        path.push(prop.clone());
                        walk(s, path, true, out)?;
                        path.pop();
                    }
                }
                "x-mcp-header" => {}
                // Anything reached another way may not carry an annotation.
                _ if sub.is_object() || sub.is_array() => {
                    let mut stray = Vec::new();
                    find_any(sub, &mut stray);
                    if let Some(name) = stray.first() {
                        return Err(format!("x-mcp-header `{name}` is under `{key}`, not reached through properties"));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    fn find_any(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(h) = m.get("x-mcp-header") {
                    out.push(h.as_str().unwrap_or("?").to_string());
                }
                m.values().for_each(|s| find_any(s, out));
            }
            Value::Array(a) => a.iter().for_each(|s| find_any(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(schema, &mut Vec::new(), false, &mut out)?;
    let mut seen = std::collections::HashSet::new();
    for (_, name) in &out {
        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(format!("x-mcp-header `{name}` is used twice"));
        }
    }
    Ok(out)
}

/// RFC 9110 token characters.
fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// A header value as sent: plain when it is printable ASCII without
/// surrounding spaces, otherwise `=?base64?…?=`.
pub fn encode_header_value(v: &str) -> String {
    let plain = v.bytes().all(|b| (0x20..=0x7e).contains(&b)) && v.trim() == v && !(v.starts_with("=?base64?") && v.ends_with("?="));
    if plain {
        return v.to_string();
    }
    let mut b = super::oauth::base64url(v.as_bytes()).replace('-', "+").replace('_', "/");
    while b.len() % 4 != 0 {
        b.push('=');
    }
    format!("=?base64?{b}?=")
}

/// A tool result as text for the model: text parts as they are, structured
/// content as JSON when there is no text, other parts named.
pub fn render_result(result: &Value) -> CallResult {
    let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
    let mut parts = Vec::new();
    for c in result.get("content").and_then(Value::as_array).into_iter().flatten() {
        match c.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => parts.push(c.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
            "resource" => {
                let r = &c["resource"];
                match r.get("text").and_then(Value::as_str) {
                    Some(t) => parts.push(t.to_string()),
                    None => parts.push(format!("[resource {}]", r.get("uri").and_then(Value::as_str).unwrap_or("?"))),
                }
            }
            "resource_link" => parts.push(format!(
                "[link {} {}]",
                c.get("name").and_then(Value::as_str).unwrap_or(""),
                c.get("uri").and_then(Value::as_str).unwrap_or("")
            )),
            other => parts.push(format!("[{} content, {} omitted]", other, c.get("mimeType").and_then(Value::as_str).unwrap_or("binary"))),
        }
    }
    if parts.is_empty() {
        if let Some(s) = result.get("structuredContent") {
            parts.push(s.to_string());
        }
    }
    CallResult { text: parts.join("\n"), is_error, structured: result.get("structuredContent").cloned() }
}

// ---------------------------------------------------------------------------
// stdio

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>;

struct Stdio {
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Pending,
    dead: Arc<AtomicBool>,
    _child: Child,
}

impl Stdio {
    fn spawn(server: &str, cfg: &McpServerConfig) -> Result<Stdio> {
        let program = crate::util::expand_tilde(&cfg.command);
        let mut child = tokio::process::Command::new(&program)
            .args(&cfg.args)
            .envs(&cfg.env)
            .stdin(PipeMode::piped())
            .stdout(PipeMode::piped())
            .stderr(PipeMode::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting `{}` for MCP server `{server}`", cfg.command))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?;
        let pending: Pending = Arc::default();
        let dead = Arc::new(AtomicBool::new(false));
        let (replies_tx, mut replies_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();

        let name = server.to_string();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::debug!(server = %name, "mcp stderr: {line}");
            }
        });

        let (p, d, name) = (pending.clone(), dead.clone(), server.to_string());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                    tracing::debug!(server = %name, "mcp stdout (not JSON-RPC): {line}");
                    continue;
                };
                if let Some(reply) = answer_server_request(&msg) {
                    let _ = replies_tx.send(reply);
                    continue;
                }
                if let Some(id) = msg.get("id").and_then(Value::as_i64) {
                    if let Some(tx) = p.lock().await.remove(&id) {
                        let _ = tx.send(msg);
                    }
                }
            }
            d.store(true, Ordering::Relaxed);
            // Whoever is waiting learns that the server is gone.
            p.lock().await.clear();
            tracing::info!(server = %name, "MCP server exited");
        });

        let stdin = Arc::new(Mutex::new(stdin));
        // Answers to the server's own requests go out through the same pipe.
        let out = stdin.clone();
        tokio::spawn(async move {
            while let Some(reply) = replies_rx.recv().await {
                if write_line(&out, &reply).await.is_err() {
                    break;
                }
            }
        });
        Ok(Stdio { stdin, pending, dead, _child: child })
    }

    async fn send(&self, msg: &Value) -> Result<()> {
        if self.dead.load(Ordering::Relaxed) {
            bail!("the MCP server has exited");
        }
        write_line(&self.stdin, msg).await
    }

    async fn call(&self, id: i64, msg: &Value) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        if let Err(e) = self.send(msg).await {
            self.pending.lock().await.remove(&id);
            return Err(e);
        }
        rx.await.map_err(|_| anyhow!("the MCP server exited before answering"))
    }
}

async fn write_line(stdin: &Mutex<ChildStdin>, msg: &Value) -> Result<()> {
    let mut line = msg.to_string();
    line.push('\n');
    let mut stdin = stdin.lock().await;
    stdin.write_all(line.as_bytes()).await.context("writing to the MCP server")?;
    stdin.flush().await?;
    Ok(())
}

/// What to say to a request the server makes of the client: `ping` is
/// answered, anything else is declined. None when the message is not one.
fn answer_server_request(msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str)?;
    let id = msg.get("id")?.clone();
    if id.is_null() {
        return None;
    }
    Some(match method {
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "roots/list" => json!({ "jsonrpc": "2.0", "id": id, "result": { "roots": [] } }),
        _ => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("narsil does not support {method}") } }),
    })
}

// ---------------------------------------------------------------------------
// Streamable HTTP

struct Http {
    url: String,
    headers: Vec<(String, String)>,
    auth: Auth,
    http: reqwest::Client,
    session: Mutex<Option<String>>,
    version: Mutex<Option<String>>,
}

impl Http {
    fn new(cfg: &McpServerConfig, auth: Auth) -> Result<Http> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .user_agent(concat!("narsil/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Http {
            url: cfg.url.clone(),
            headers: cfg.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            auth,
            http,
            session: Mutex::new(None),
            version: Mutex::new(None),
        })
    }

    async fn bearer(&self, refresh: bool) -> Result<Option<String>> {
        match &self.auth {
            Auth::None => Ok(None),
            Auth::Bearer(t) => Ok(Some(t.clone())),
            Auth::OAuth { paths, server } => super::oauth::access_token(paths, server, refresh).await,
        }
    }

    /// POST one message. Returns the response, after one retry with a
    /// refreshed token if the first was refused as unauthorised.
    async fn post(&self, msg: &Value, extra: &[(String, String)], timeout: Duration) -> Result<reqwest::Response> {
        let mut refreshed = false;
        loop {
            let mut req = self
                .http
                .post(&self.url)
                .timeout(timeout)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .json(msg);
            for (k, v) in &self.headers {
                req = req.header(k, v);
            }
            if let Some(s) = self.session.lock().await.as_ref() {
                req = req.header("Mcp-Session-Id", s);
            }
            if let Some(v) = self.version.lock().await.as_ref() {
                req = req.header("MCP-Protocol-Version", v);
                // The modern revision routes on headers that repeat the body.
                if v.as_str() >= MODERN_VERSION {
                    if let Some(method) = msg.get("method").and_then(Value::as_str) {
                        req = req.header("Mcp-Method", method);
                        let name = match method {
                            "tools/call" | "prompts/get" => msg["params"].get("name"),
                            "resources/read" => msg["params"].get("uri"),
                            _ => None,
                        };
                        if let Some(name) = name.and_then(Value::as_str) {
                            req = req.header("Mcp-Name", encode_header_value(name));
                        }
                    }
                    for (k, v) in extra {
                        req = req.header(k, v);
                    }
                }
            }
            if let Some(token) = self.bearer(refreshed).await? {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.with_context(|| format!("reaching {}", self.url))?;
            let status = resp.status();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                if !refreshed && matches!(self.auth, Auth::OAuth { .. }) && super::oauth::has_tokens(&self.auth) {
                    refreshed = true;
                    continue;
                }
                let server = match &self.auth {
                    Auth::OAuth { server, .. } => server.clone(),
                    _ => String::new(),
                };
                bail!(super::NeedsLogin { server, url: self.url.clone() });
            }
            if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
                *self.session.lock().await = Some(s.to_string());
            }
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                // A modern server explains a 4xx with a JSON-RPC error.
                if let Some(err) = serde_json::from_str::<Value>(&body).ok().and_then(|v| v.get("error").cloned()) {
                    return Err(RpcError::from_reply(format!("{} answered HTTP {status}", self.url), &err).into());
                }
                bail!("{} answered HTTP {status}: {}", self.url, crate::util::first_line(&body, 300));
            }
            return Ok(resp);
        }
    }

    async fn call(&self, id: i64, msg: &Value, extra: &[(String, String)], timeout: Duration) -> Result<Value> {
        let resp = self.post(msg, extra, timeout).await?;
        let kind = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        if kind.starts_with("text/event-stream") {
            let mut decoder = SseDecoder::default();
            let mut body = resp.bytes_stream();
            while let Some(chunk) = body.next().await {
                for event in decoder.push(&chunk.context("reading the MCP server's event stream")?) {
                    let Ok(v) = serde_json::from_str::<Value>(&event.data) else { continue };
                    if v.get("id").and_then(Value::as_i64) == Some(id) && (v.get("result").is_some() || v.get("error").is_some()) {
                        return Ok(v);
                    }
                    if let Some(reply) = answer_server_request(&v) {
                        let _ = self.post(&reply, &[], Duration::from_secs(30)).await;
                    }
                }
            }
            bail!("the MCP server's event stream ended without an answer");
        }
        let v: Value = resp.json().await.context("the MCP server's answer is not JSON")?;
        // A batch is allowed; find ours.
        if let Value::Array(items) = v {
            return items.into_iter().find(|m| m.get("id").and_then(Value::as_i64) == Some(id)).ok_or_else(|| anyhow!("no answer in the batch"));
        }
        Ok(v)
    }
}

#[cfg(test)]
pub fn tests_answer(msg: &Value) -> Option<Value> {
    answer_server_request(msg)
}
