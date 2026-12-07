//! MCP servers: their tools offered to sessions next to narsil's own.
//!
//! Each server configured under `[mcp.servers.*]` contributes its tools as
//! `mcp__<server>__<tool>`. What a server offers is kept on disk
//! (`mcp-tools.json` in the data directory), so the tool set a session is
//! given is the same from one request to the next, and the same after a
//! restart, before any server has been reached. The daemon connects to each
//! server when it starts and on reload, and brings that list up to date.
//!
//! Connections are made when first needed and kept. A stdio server that
//! exits is started again on the next call.

pub mod client;
pub mod oauth;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::{Config, McpServerConfig, Paths};
use crate::engine::Decision;
use crate::types::ToolSpec;

pub use client::{Ask, Auth, CallResult, Choice, Client, Form, Reply, Tool};

/// Notion's hosted MCP server, which `narsil mcp add notion` sets up.
pub const NOTION_URL: &str = "https://mcp.notion.com/mcp";
/// Google's hosted Gmail MCP server, which `narsil mcp add gmail` sets up.
/// `/mcp/v1` and not `/mcp/v1self`: narsil answers the server's approval
/// prompts, so it can have every tool.
pub const GMAIL_URL: &str = "https://gmailmcp.googleapis.com/mcp/v1";
/// What Google's guide for the Gmail server asks for: read, draft and send,
/// label and trash, and filters. Not `https://mail.google.com/`, which can
/// also delete for good.
pub const GMAIL_SCOPES: [&str; 4] = [
    "https://www.googleapis.com/auth/gmail.readonly",
    "https://www.googleapis.com/auth/gmail.compose",
    "https://www.googleapis.com/auth/gmail.modify",
    "https://www.googleapis.com/auth/gmail.settings.basic",
];
/// The services `narsil mcp add <name>` knows without a url.
pub const KNOWN: &str = "`notion` and `gmail`";

/// A remote server refused narsil until someone signs in.
#[derive(Debug)]
pub struct NeedsLogin {
    pub server: String,
    pub url: String,
}

impl std::fmt::Display for NeedsLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.server.is_empty() {
            write!(f, "{} refused the request as unauthorised; check its token", self.url)
        } else {
            write!(f, "MCP server `{}` needs signing in to: run `narsil mcp login {}` (or use /mcp in the TUI)", self.server, self.server)
        }
    }
}

impl std::error::Error for NeedsLogin {}

/// Where a server stands, as the CLI and the TUI show it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", content = "detail", rename_all = "snake_case")]
pub enum State {
    /// Not reached since narsil started.
    Idle,
    Connecting,
    Ready,
    NeedsLogin,
    /// Waiting for the user to approve in the browser, at this URL (empty
    /// until it is known).
    SigningIn(String),
    Failed(String),
    Disabled,
}

impl State {
    pub fn label(&self) -> String {
        match self {
            State::Idle => "not connected yet".into(),
            State::Connecting => "connecting".into(),
            State::Ready => "connected".into(),
            State::NeedsLogin => "needs sign-in".into(),
            State::SigningIn(_) => "waiting for sign-in in the browser".into(),
            State::Failed(why) => format!("failed: {why}"),
            State::Disabled => "disabled".into(),
        }
    }
}

/// One server, for a listing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    /// The url, or the command line.
    pub target: String,
    pub enabled: bool,
    pub state: State,
    /// How many tools it offers to sessions (after `tools` filtering).
    pub tools: usize,
    /// Whether it is signed in to with OAuth (`narsil mcp login`).
    pub oauth: bool,
    /// For an OAuth server that narsil holds a sign-in for: the account, if
    /// the server said (else empty). None: not signed in.
    pub signed_in: Option<String>,
    /// The pack it comes from; empty for config.toml's own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pack: String,
}

/// What a server offered when last asked, and for which configuration.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Cached {
    fingerprint: String,
    tools: Vec<Tool>,
    /// What the server said, when it was reached, about how to use it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    instructions: String,
}

struct Registry {
    clients: tokio::sync::Mutex<HashMap<String, Arc<Client>>>,
    /// One connection attempt per server at a time.
    connecting: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    catalog: RwLock<Option<BTreeMap<String, Cached>>>,
    states: RwLock<BTreeMap<String, State>>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| Registry {
    clients: Default::default(),
    connecting: Default::default(),
    catalog: RwLock::new(None),
    states: Default::default(),
});

/// What identifies a server's configuration: a changed url or command means
/// what was cached about it no longer holds.
fn fingerprint(cfg: &McpServerConfig) -> String {
    if cfg.url.is_empty() { format!("{} {}", cfg.command, cfg.args.join(" ")) } else { cfg.url.clone() }
}

fn catalog_file(paths: &Paths) -> std::path::PathBuf {
    paths.data_dir.join("mcp-tools.json")
}

fn with_catalog<T>(f: impl FnOnce(&mut BTreeMap<String, Cached>) -> T) -> T {
    let mut guard = REGISTRY.catalog.write().unwrap_or_else(|e| e.into_inner());
    let catalog = guard.get_or_insert_with(|| {
        std::fs::read_to_string(catalog_file(&Paths::resolve())).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    });
    f(catalog)
}

/// Read the catalog from disk again (another process may have refreshed it).
pub fn reload_catalog() {
    *REGISTRY.catalog.write().unwrap_or_else(|e| e.into_inner()) = None;
}

fn store_tools(paths: &Paths, server: &str, cfg: &McpServerConfig, tools: Vec<Tool>, instructions: &str) {
    let snapshot = with_catalog(|c| {
        c.insert(server.to_string(), Cached { fingerprint: fingerprint(cfg), tools, instructions: instructions.trim().to_string() });
        serde_json::to_string_pretty(c).unwrap_or_default()
    });
    let path = catalog_file(paths);
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, snapshot).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn set_state(server: &str, state: State) {
    REGISTRY.states.write().unwrap_or_else(|e| e.into_inner()).insert(server.to_string(), state);
}

fn state_of(server: &str) -> State {
    REGISTRY.states.read().unwrap_or_else(|e| e.into_inner()).get(server).cloned().unwrap_or(State::Idle)
}

/// The name a session sees for a server's tool. Provider APIs allow
/// `[A-Za-z0-9_-]{1,64}`.
pub fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect::<String>();
    let mut name = format!("mcp__{}__{}", clean(server), clean(tool));
    name.truncate(64);
    name
}

/// The tools of one server that sessions are offered, as cached.
fn offered(server: &str, cfg: &McpServerConfig) -> Vec<Tool> {
    with_catalog(|c| match c.get(server) {
        Some(cached) if cached.fingerprint == fingerprint(cfg) => {
            cached.tools.iter().filter(|t| cfg.tools.is_empty() || cfg.tools.contains(&t.name)).cloned().collect()
        }
        _ => Vec::new(),
    })
}

/// Tool specs for every enabled server, in a fixed order: servers by name,
/// each server's tools in the order it gave them.
pub fn specs(cfg: &Config) -> Vec<ToolSpec> {
    let mut v = Vec::new();
    for (server, scfg) in cfg.mcp.servers.iter().filter(|(_, s)| s.enabled) {
        for t in offered(server, scfg) {
            let mut schema = t.input_schema.clone();
            if !schema.is_object() {
                schema = json!({ "type": "object", "properties": {} });
            }
            if schema.get("type").is_none() {
                schema["type"] = json!("object");
            }
            let description = if t.description.trim().is_empty() { format!("{} (from the {server} MCP server)", t.name) } else { t.description.clone() };
            v.push(ToolSpec { name: exposed_name(server, &t.name), description: crate::util::truncate_middle(&description, 4000), schema });
        }
    }
    v
}

/// What each enabled server that offers tools said about how to use them
/// (the `instructions` of its handshake), as cached: server by name, each
/// cut to a length that cannot crowd out the rest of a system prompt.
pub fn instructions(cfg: &Config) -> Vec<(String, String)> {
    cfg.mcp
        .servers
        .iter()
        .filter(|(_, s)| s.enabled)
        .filter_map(|(server, scfg)| {
            let text = with_catalog(|c| c.get(server).filter(|k| k.fingerprint == fingerprint(scfg)).map(|k| k.instructions.clone()))?;
            (!text.is_empty() && !offered(server, scfg).is_empty()).then(|| (server.clone(), crate::util::truncate_middle(&text, 4000)))
        })
        .collect()
}

/// The server and tool behind an exposed name.
pub fn lookup(cfg: &Config, name: &str) -> Option<(String, Tool)> {
    if !name.starts_with("mcp__") {
        return None;
    }
    cfg.mcp.servers.iter().filter(|(_, s)| s.enabled).find_map(|(server, scfg)| {
        offered(server, scfg).into_iter().find(|t| exposed_name(server, &t.name) == name).map(|t| (server.clone(), t))
    })
}

/// Whether a call needs approval in `ask` mode: anything the server does not
/// mark read-only, unless the server is one that asks the user itself
/// (`server_approves`).
pub fn needs_approval(cfg: &Config, name: &str) -> bool {
    lookup(cfg, name).is_none_or(|(server, t)| !t.read_only() && !cfg.mcp.servers.get(&server).is_some_and(|s| s.server_approves))
}

/// Whether a server is signed in to with OAuth: a remote server given no
/// token of its own (`bearer_env` or an Authorization header).
pub fn uses_oauth(cfg: &McpServerConfig) -> bool {
    !cfg.url.is_empty() && cfg.bearer_env.is_empty() && !cfg.headers.keys().any(|k| k.eq_ignore_ascii_case("authorization"))
}

fn auth_for(paths: &Paths, server: &str, cfg: &McpServerConfig) -> Result<Auth> {
    if cfg.url.is_empty() {
        return Ok(Auth::None);
    }
    if !cfg.bearer_env.is_empty() {
        return match std::env::var(&cfg.bearer_env) {
            Ok(t) if !t.is_empty() => Ok(Auth::Bearer(t)),
            _ => bail!("MCP server `{server}` takes its token from ${}, which is not set for the daemon", cfg.bearer_env),
        };
    }
    if !uses_oauth(cfg) {
        return Ok(Auth::None);
    }
    Ok(Auth::OAuth { paths: paths.clone(), server: server.to_string() })
}

/// Check a server's name and configuration before it is saved. The name
/// becomes part of each tool's name, which providers cap at 64 characters.
pub fn validate(name: &str, cfg: &McpServerConfig) -> Result<()> {
    if name.is_empty() || name.len() > 24 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("`{name}` will not do as a server name: use 1 to 24 letters, digits, `-` or `_`");
    }
    match (cfg.url.is_empty(), cfg.command.is_empty()) {
        (true, true) => bail!("give `{name}` a url (a remote server) or a command (a local one)"),
        (false, false) => bail!("give `{name}` a url or a command, not both"),
        (false, true) => {
            let u = reqwest::Url::parse(&cfg.url).map_err(|e| anyhow!("{} is not a url: {e}", cfg.url))?;
            if !matches!(u.scheme(), "http" | "https") {
                bail!("{} is not an http(s) url", cfg.url);
            }
        }
        (true, false) => {}
    }
    Ok(())
}

/// The configuration `narsil mcp add <name>` uses when given neither a url
/// nor a command: the hosted server of a service narsil knows.
pub fn preset(name: &str) -> Option<McpServerConfig> {
    match name {
        "notion" => Some(McpServerConfig { url: NOTION_URL.into(), ..Default::default() }),
        "gmail" => Some(McpServerConfig {
            url: GMAIL_URL.into(),
            scopes: GMAIL_SCOPES.iter().map(|s| s.to_string()).collect(),
            // Google asks before sending, trashing and the like, and its
            // guide says to leave that to the server rather than ask twice.
            server_approves: true,
            ..Default::default()
        }),
        _ => None,
    }
}

/// Google's servers (Gmail, Drive, Calendar, …) are signed in to with a
/// client the user makes in Google Cloud, as Google registers no one.
pub fn wants_own_client(cfg: &McpServerConfig) -> bool {
    reqwest::Url::parse(&cfg.url).ok().and_then(|u| u.host_str().map(|h| h.ends_with(".googleapis.com"))).unwrap_or(false)
}

/// How to sign in to a server, as a command to run.
pub fn sign_in_hint(paths: &Paths, name: &str, cfg: &McpServerConfig) -> String {
    if wants_own_client(cfg) && !oauth::grant(paths, name).is_some_and(|g| g.own_client) {
        format!(
            "narsil mcp login {name} --client-file <file>\n  (Google registers no one: make a Desktop app OAuth client in Google Cloud and give the \
             JSON file it offers to download; see docs/mcp.md, \"Gmail\")"
        )
    } else {
        format!("narsil mcp login {name}")
    }
}

/// The live connection to a server, made if there is none.
async fn connection(paths: &Paths, cfg: &Config, server: &str) -> Result<Arc<Client>> {
    let scfg = cfg.mcp.servers.get(server).ok_or_else(|| anyhow!("no MCP server `{server}` is configured"))?;
    if !scfg.enabled {
        bail!("MCP server `{server}` is disabled");
    }
    if let Some(c) = REGISTRY.clients.lock().await.get(server).filter(|c| c.alive()) {
        return Ok(c.clone());
    }
    let gate = REGISTRY.connecting.lock().unwrap_or_else(|e| e.into_inner()).entry(server.to_string()).or_default().clone();
    let _one = gate.lock().await;
    if let Some(c) = REGISTRY.clients.lock().await.get(server).filter(|c| c.alive()) {
        return Ok(c.clone());
    }
    if !signing_in(server) {
        set_state(server, State::Connecting);
    }
    let made = async { Client::connect(server, scfg, auth_for(paths, server, scfg)?).await }.await;
    match made {
        Ok(c) => {
            tracing::info!(server = %server, protocol = %c.era().version(), "MCP server speaks {}", match c.era() {
                client::Era::Modern(_) => "the stateless protocol",
                client::Era::Legacy(_) => "the initialize handshake",
            });
            let c = Arc::new(c);
            REGISTRY.clients.lock().await.insert(server.to_string(), c.clone());
            set_state(server, State::Ready);
            Ok(c)
        }
        Err(e) => {
            set_failed(server, &e);
            Err(e)
        }
    }
}

fn failure_state(e: &anyhow::Error) -> State {
    if asks_for_sign_in(e) {
        State::NeedsLogin
    } else {
        State::Failed(crate::util::first_line(&explain(e), 200))
    }
}

/// Whether a server was reached and refused narsil until someone signs in.
pub fn asks_for_sign_in(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.downcast_ref::<NeedsLogin>().is_some_and(|n| !n.server.is_empty()))
}

/// Why a server could not be reached, in words that say what to look at: the usual mistakes
/// (nothing there, a name that is not one, a certificate of the server's own making, an address
/// that is not an MCP server) are named; anything else is the error as it came.
pub fn explain(e: &anyhow::Error) -> String {
    explain_text(&format!("{e:#}"))
}

/// Whether a remote server's address is this machine's own (127.0.0.1, localhost, ::1). Such a
/// server is not signed in to in the browser: it takes a token, or nothing at all.
pub fn on_this_machine(url: &str) -> bool {
    let host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_string()));
    host.is_some_and(|h| h == "localhost" || h.ends_with(".localhost") || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

/// The error with the plain words first, where there are some, and the error as it came after.
pub fn explained(e: anyhow::Error) -> anyhow::Error {
    let (plain, full) = (explain(&e), format!("{e:#}"));
    if plain == full { e } else { anyhow!("{plain}\n  ({})", crate::util::first_line(&full, 300)) }
}

fn explain_text(full: &str) -> String {
    let low = full.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|p| low.contains(p));
    let plain = if has(&["certificate", "invalidcertificate"]) {
        "its certificate is not one this machine trusts (a local server's own, self-signed one?). narsil does not \
         accept those: use the server's plain http:// address if it has one"
    } else if has(&["publishes no oauth metadata"]) {
        "it has no sign-in in the browser: it wants a token (an API key) instead. Remove it and add it again with \
         --bearer-env VAR, naming an environment variable of the daemon's that holds the token, or with \
         --header \"Authorization: Bearer <token>\""
    } else if has(&["connection refused"]) {
        "nothing is listening at that address: is the server running, and is the port right?"
    } else if has(&["dns error", "failed to lookup address", "name or service not known", "nodename nor servname"]) {
        "that host name cannot be found: is the address spelled right?"
    } else if has(&["timed out", "did not answer"]) {
        "it did not answer in time: is the address right, and can this machine reach it?"
    } else if has(&["no such file or directory", "os error 2"]) && low.contains("starting `") {
        "its command cannot be found: is the program installed, and is its name or path right?"
    } else if has(&["answered http 404", "answered http 405", "expected value", "event stream ended", "answered http 30"]) {
        "something answers there, but not as an MCP server: is the path right? Many servers are at /mcp, not /"
    } else {
        return full.to_string();
    };
    plain.to_string()
}

/// Drop the connection to a server, if there is one.
pub async fn disconnect(server: &str) {
    REGISTRY.clients.lock().await.remove(server);
}

/// Connect to a server and bring what it offers up to date. Returns how many
/// tools it has (before `tools` filtering).
pub async fn refresh(paths: &Paths, cfg: &Config, server: &str) -> Result<usize> {
    disconnect(server).await;
    let scfg = cfg.mcp.servers.get(server).ok_or_else(|| anyhow!("no MCP server `{server}` is configured"))?;
    let c = connection(paths, cfg, server).await?;
    match c.list_tools().await {
        Ok(tools) => {
            let n = tools.len();
            store_tools(paths, server, scfg, tools, &c.instructions);
            Ok(n)
        }
        Err(e) => {
            set_failed(server, &e);
            disconnect(server).await;
            Err(e)
        }
    }
}

/// `refresh`, in the background: where it got to shows in the server's state.
pub fn refresh_in_background(paths: &Paths, cfg: Arc<Config>, server: &str) {
    if !signing_in(server) {
        set_state(server, State::Connecting);
    }
    let (paths, server) = (paths.clone(), server.to_string());
    tokio::spawn(async move {
        if let Err(e) = refresh(&paths, &cfg, &server).await {
            tracing::warn!(server = %server, "MCP server not reachable: {e:#}");
        }
    });
}

/// Sign-ins under way, by server, each with a number of its own: a new one
/// for the same server replaces the old.
static LOGINS: LazyLock<std::sync::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>> = LazyLock::new(Default::default);
static NEXT_LOGIN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn signing_in(server: &str) -> bool {
    LOGINS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(server)
}

/// How a failed attempt to reach a server is shown, unless a sign-in has
/// begun since: its state is the one to show.
fn set_failed(server: &str, e: &anyhow::Error) {
    if !signing_in(server) {
        set_state(server, failure_state(e));
    }
}

/// Sign in to a remote server in the background, from the daemon: the
/// browser opens on this machine, and the server's state is `SigningIn`
/// with the URL to visit until it is done. Then the server is reached again.
pub fn begin_login(paths: &Paths, cfg: Arc<Config>, server: &str) -> Result<()> {
    let scfg = cfg.mcp.servers.get(server).ok_or_else(|| anyhow!("no MCP server `{server}` is configured"))?;
    if scfg.url.is_empty() {
        bail!("`{server}` is a local server; there is nothing to sign in to");
    }
    if !uses_oauth(scfg) {
        bail!("`{server}` is given its token by its configuration (bearer_env or an Authorization header), not by signing in");
    }
    // Said here, before any browser: without a client of the user's own the sign-in can only fail.
    if wants_own_client(scfg) && !oauth::grant(paths, server).is_some_and(|g| g.own_client && !g.client_id.is_empty()) {
        bail!(
            "Google registers no one, so `{server}` is first signed in to from a shell, with a Desktop app OAuth client you make \
             in Google Cloud: narsil mcp login {server} --client-file <file> (see docs/mcp.md, \"Gmail\")"
        );
    }
    set_state(server, State::SigningIn(String::new()));
    let (paths, name, url, scopes, enabled) = (paths.clone(), server.to_string(), scfg.url.clone(), scfg.scopes.clone(), scfg.enabled);
    let id = NEXT_LOGIN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Held until the task is entered, so that it cannot finish and leave before it is.
    let mut logins = LOGINS.lock().unwrap_or_else(|e| e.into_inner());
    let task = tokio::spawn(async move {
        let shown = name.clone();
        let result = oauth::login(&paths, &name, &url, &scopes, move |u| set_state(&shown, State::SigningIn(u.to_string()))).await;
        {
            let mut logins = LOGINS.lock().unwrap_or_else(|e| e.into_inner());
            if logins.get(&name).is_some_and(|(mine, _)| *mine == id) {
                logins.remove(&name);
            }
        }
        match result {
            Ok(_) if enabled => {
                if let Err(e) = refresh(&paths, &cfg, &name).await {
                    tracing::warn!(server = %name, "signed in, but the MCP server is not reachable: {e:#}");
                }
            }
            Ok(_) => set_state(&name, State::Disabled),
            Err(e) => {
                tracing::warn!(server = %name, "MCP sign-in failed: {e:#}");
                set_state(&name, State::Failed(format!("sign-in failed: {}", crate::util::first_line(&format!("{e:#}"), 200))));
            }
        }
    });
    if let Some((_, old)) = logins.insert(server.to_string(), (id, task.abort_handle())) {
        old.abort();
    }
    Ok(())
}

/// Give up a sign-in under way for this server, if there is one.
pub fn cancel_login(server: &str) {
    if let Some((_, task)) = LOGINS.lock().unwrap_or_else(|e| e.into_inner()).remove(server) {
        task.abort();
    }
}

/// Forget the sign-in for a server and let its connection go. Returns
/// whether there was one.
pub async fn logout(paths: &Paths, server: &str) -> Result<bool> {
    cancel_login(server);
    let had = oauth::forget(paths, server)?;
    disconnect(server).await;
    set_state(server, State::NeedsLogin);
    Ok(had)
}

/// Reach every enabled server and refresh what it offers, each in its own
/// task. Servers no longer configured are let go.
pub async fn sync_all(paths: &Paths, cfg: &Arc<Config>) {
    reload_catalog();
    let configured: Vec<String> = cfg.mcp.servers.keys().cloned().collect();
    REGISTRY.clients.lock().await.retain(|name, _| configured.contains(name));
    for (server, scfg) in &cfg.mcp.servers {
        if !scfg.enabled {
            disconnect(server).await;
            set_state(server, State::Disabled);
            continue;
        }
        // A sign-in under way reaches the server itself when it is done.
        if signing_in(server) {
            continue;
        }
        disconnect(server).await;
        let (paths, cfg, server) = (paths.clone(), cfg.clone(), server.clone());
        tokio::spawn(async move {
            match refresh(&paths, &cfg, &server).await {
                Ok(n) => tracing::info!(server = %server, tools = n, "MCP server connected"),
                Err(e) => tracing::warn!(server = %server, "MCP server not reachable: {e:#}"),
            }
        });
    }
}

/// Call a server's tool. A connection that has gone away is made again once.
/// `ask` puts a server's question (see [`client::Form`]) to the user.
pub async fn call(
    paths: &Paths,
    cfg: &Config,
    server: &str,
    tool: &str,
    arguments: Value,
    cancel: &CancellationToken,
    ask: Ask<'_, '_>,
) -> Result<CallResult> {
    let scfg = cfg.mcp.servers.get(server).ok_or_else(|| anyhow!("no MCP server `{server}` is configured"))?;
    let timeout = Duration::from_secs(if scfg.timeout_secs == 0 { 300 } else { scfg.timeout_secs });
    let c = connection(paths, cfg, server).await?;
    match c.call_tool(tool, arguments.clone(), timeout, cancel, ask).await {
        Err(e) if !c.alive() || (matches!(c.era(), client::Era::Legacy(_)) && is_stale_session(&e)) => {
            disconnect(server).await;
            let c = connection(paths, cfg, server).await?;
            c.call_tool(tool, arguments, timeout, cancel, ask).await
        }
        Err(e) => {
            if e.chain().any(|c| c.downcast_ref::<NeedsLogin>().is_some()) {
                set_state(server, State::NeedsLogin);
                disconnect(server).await;
            }
            Err(e)
        }
        ok => ok,
    }
}

/// What a server's approval question looks like to the user: what it says,
/// and what each of narsil's answers (y, a, n) will send.
pub fn question(server: &str, form: &Form) -> String {
    let mut out = format!("{server} asks you to approve this:\n{}\n", form.message.trim());
    let label = |r: Reply| match r {
        Reply::Allow(v) | Reply::Deny(Some(v)) => form.choices.iter().find(|c| c.value == v).map(|c| c.label.clone()).unwrap_or(v),
        Reply::Deny(None) => "decline".into(),
    };
    out.push_str(&format!(
        "\ny: {}  ·  a: {}  ·  n: {}",
        label(answer(form, Decision::Allow)),
        label(answer(form, Decision::Always)),
        label(answer(form, Decision::Deny))
    ));
    out
}

/// The choice that matches the user's answer: once for yes; for always, the
/// standing permission for this tool when the server offers one, as that is
/// what narsil's own `a` means (Google also offers narrower ones, for one
/// recipient or owner, which narsil does not choose); and the form's own no,
/// or declining when it has none.
pub fn answer(form: &Form, decision: Decision) -> Reply {
    use client::{says_no, says_yes};
    let upper = |c: &Choice| c.value.to_ascii_uppercase();
    let once = form.choices.iter().find(|c| says_yes(&c.value) && !upper(c).contains("ALWAYS"));
    let always = form
        .choices
        .iter()
        .filter(|c| says_yes(&c.value) && upper(c).contains("ALWAYS"))
        .min_by_key(|c| !upper(c).contains("TOOL"));
    let yes = |c: Option<&Choice>| c.or(once).or_else(|| form.choices.iter().find(|c| says_yes(&c.value))).map(|c| Reply::Allow(c.value.clone()));
    let no = || Reply::Deny(form.choices.iter().find(|c| says_no(&c.value)).map(|c| c.value.clone()));
    match decision {
        Decision::Allow => yes(once).unwrap_or_else(no),
        Decision::Always => yes(always).unwrap_or_else(no),
        Decision::Deny => no(),
    }
}

/// A remote legacy server forgot the session (it restarted): HTTP 404 with
/// a session id. (A modern server answers 404 to a method it lacks.)
fn is_stale_session(e: &anyhow::Error) -> bool {
    format!("{e:#}").contains("HTTP 404")
}

/// Every configured server and where it stands.
pub fn servers(paths: &Paths, cfg: &Config) -> Vec<ServerInfo> {
    cfg.mcp
        .servers
        .iter()
        .map(|(name, s)| ServerInfo {
            name: name.clone(),
            target: if s.url.is_empty() { std::iter::once(s.command.clone()).chain(s.args.iter().cloned()).collect::<Vec<_>>().join(" ") } else { s.url.clone() },
            enabled: s.enabled,
            state: if s.enabled { state_of(name) } else { State::Disabled },
            tools: offered(name, s).len(),
            oauth: uses_oauth(s),
            signed_in: uses_oauth(s)
                .then(|| oauth::grant(paths, name).filter(|g| !g.access_token.is_empty()).map(|g| g.account))
                .flatten(),
            pack: s.pack.clone(),
        })
        .collect()
}

/// The names of a server's tools, as cached, and whether each is offered.
pub fn tool_names(cfg: &Config, server: &str) -> Vec<(String, bool, bool)> {
    let Some(scfg) = cfg.mcp.servers.get(server) else { return Vec::new() };
    with_catalog(|c| match c.get(server) {
        Some(cached) if cached.fingerprint == fingerprint(scfg) => cached
            .tools
            .iter()
            .map(|t| (t.name.clone(), scfg.tools.is_empty() || scfg.tools.contains(&t.name), t.read_only()))
            .collect(),
        _ => Vec::new(),
    })
}

#[cfg(test)]
mod tests;
