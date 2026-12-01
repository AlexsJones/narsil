//! OAuth for remote MCP servers, as the MCP authorization spec lays it out:
//! discovery (RFC 9728, then RFC 8414), dynamic client registration
//! (RFC 7591), the authorization code flow with PKCE (RFC 7636) through a
//! loopback redirect (RFC 8252), and refresh.
//!
//! An authorization server that lets nobody register (Google's) is signed in
//! to with a client the user made there and gave narsil (`set_client`): kept
//! with the grant, marked `own_client`, and never registered or replaced.
//!
//! Grants are kept in `mcp-auth.json` in the config directory, mode 0600,
//! one per server. Refresh tokens rotate on use and replaying a retired one
//! can revoke the whole grant (Notion does), so a refresh holds a lock across
//! processes, re-reads the file under it, and writes the new pair atomically
//! before the access token is used.

use std::collections::BTreeMap;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::config::{Paths, set_mode};
use crate::util::now as now_secs;

/// Refresh this long before the access token runs out.
const REFRESH_AHEAD_SECS: i64 = 300;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Grant {
    /// The MCP endpoint the tokens are for (the OAuth `resource`).
    pub resource: String,
    pub issuer: String,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    pub redirect_uri: String,
    pub access_token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    /// Unix seconds; 0 when the server did not say.
    pub expires_at: i64,
    /// Who connected, when the server says (Notion does): for `narsil mcp list`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub account: String,
    /// The client is one the user made with the authorization server and gave
    /// narsil, not one narsil registered: it is kept until the server is removed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_client: bool,
}

/// Google's authorization server, which registers no one, and gives a
/// refresh token only when asked for offline access.
const GOOGLE_ISSUER: &str = "https://accounts.google.com";

fn is_google(issuer: &str) -> bool {
    issuer.trim_end_matches('/') == GOOGLE_ISSUER
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Grants {
    servers: BTreeMap<String, Grant>,
}

pub fn file(paths: &Paths) -> PathBuf {
    paths.config_dir.join("mcp-auth.json")
}

fn load(paths: &Paths) -> Grants {
    std::fs::read_to_string(file(paths)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Write the whole file at once: a reader sees the old grants or the new, never half.
fn save(paths: &Paths, grants: &Grants) -> Result<()> {
    paths.ensure()?;
    let path = file(paths);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(grants)?)?;
    set_mode(&tmp, 0o600);
    std::fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

pub fn grant(paths: &Paths, server: &str) -> Option<Grant> {
    load(paths).servers.remove(server)
}

fn put(paths: &Paths, server: &str, g: Grant) -> Result<()> {
    let mut all = load(paths);
    all.servers.insert(server.to_string(), g);
    save(paths, &all)
}

/// Forget a server's tokens. The client registration is kept, so signing in
/// again reuses it. Returns whether there was anything to forget.
pub fn forget(paths: &Paths, server: &str) -> Result<bool> {
    let mut all = load(paths);
    let Some(g) = all.servers.get_mut(server) else { return Ok(false) };
    let had = !g.access_token.is_empty();
    g.access_token.clear();
    g.refresh_token.clear();
    g.expires_at = 0;
    save(paths, &all)?;
    Ok(had)
}

/// Sign in to `server` with a client the user made with its authorization
/// server: its id, and its secret (empty for a public client). Tokens from a
/// different client are let go, as they no longer fit.
pub async fn set_client(paths: &Paths, server: &str, client_id: &str, client_secret: &str) -> Result<()> {
    if client_id.trim().is_empty() {
        bail!("the client id is empty");
    }
    let _lock = FileLock::take(paths).await?;
    let mut g = grant(paths, server).unwrap_or_default();
    if g.client_id != client_id.trim() {
        g = Grant::default();
    }
    g.client_id = client_id.trim().to_string();
    g.client_secret = client_secret.trim().to_string();
    g.own_client = true;
    put(paths, server, g)
}

/// The client id and secret in a client file as Google's console downloads
/// it (`client_secret_<id>.json`). Only a desktop client will do: narsil is
/// sent back to a loopback address on a port it picks, which Google allows
/// only for those.
pub fn read_client_file(path: &std::path::Path) -> Result<(String, String)> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let v: Value = serde_json::from_str(&text).with_context(|| format!("{} is not JSON", path.display()))?;
    if v.get("web").is_some() {
        bail!(
            "{} is a Web application client, and narsil needs a Desktop app client: it signs in through \
             http://127.0.0.1 on a port it picks, which Google allows only for desktop clients. Make one with \
             Application type \"Desktop app\" (and \"Use this client for an AI-powered agent\") and give that file",
            path.display()
        );
    }
    let c = v.get("installed").unwrap_or(&v);
    let s = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    if s("client_id").is_empty() {
        bail!("{} holds no client_id: give the JSON file the console offers to download for the client", path.display());
    }
    Ok((s("client_id"), s("client_secret")))
}

/// Remove everything kept for a server, registration included.
pub fn remove(paths: &Paths, server: &str) -> Result<()> {
    let mut all = load(paths);
    if all.servers.remove(server).is_some() {
        save(paths, &all)?;
    }
    Ok(())
}

pub fn has_tokens(auth: &super::client::Auth) -> bool {
    match auth {
        super::client::Auth::OAuth { paths, server } => grant(paths, server).is_some_and(|g| !g.access_token.is_empty()),
        _ => false,
    }
}

/// An exclusive lock across processes, held while the guard lives.
struct FileLock(std::fs::File);

impl FileLock {
    async fn take(paths: &Paths) -> Result<FileLock> {
        paths.ensure()?;
        let path = paths.config_dir.join("mcp-auth.lock");
        tokio::task::spawn_blocking(move || {
            let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path)?;
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
                bail!("could not lock {}", path.display());
            }
            Ok(FileLock(f))
        })
        .await?
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// One refresh at a time within this process too (flock is per open file,
/// and two tasks here would each open their own).
static REFRESHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The access token to send to `server`, refreshed first if it is about to
/// run out or `force` says the server refused it. None when narsil holds no
/// grant for the server.
pub async fn access_token(paths: &Paths, server: &str, force: bool) -> Result<Option<String>> {
    let Some(g) = grant(paths, server) else { return Ok(None) };
    if g.access_token.is_empty() {
        return Ok(None);
    }
    let fresh = g.expires_at == 0 || g.expires_at > now_secs() + REFRESH_AHEAD_SECS;
    if fresh && !force {
        return Ok(Some(g.access_token));
    }
    if g.refresh_token.is_empty() {
        if force || g.expires_at <= now_secs() {
            bail!(super::NeedsLogin { server: server.to_string(), url: g.resource.clone() });
        }
        return Ok(Some(g.access_token));
    }
    let _here = REFRESHING.lock().await;
    let _there = FileLock::take(paths).await?;
    // Someone else may have refreshed while this waited: use theirs.
    let Some(mut g2) = grant(paths, server) else { return Ok(None) };
    if g2.access_token != g.access_token && !g2.access_token.is_empty() {
        return Ok(Some(g2.access_token));
    }
    if g2.refresh_token.is_empty() {
        bail!(super::NeedsLogin { server: server.to_string(), url: g2.resource.clone() });
    }
    match refresh(&g2).await {
        Ok(t) => {
            apply(&mut g2, &t);
            put(paths, server, g2.clone())?;
            tracing::info!(server, "MCP access token refreshed");
            Ok(Some(g2.access_token))
        }
        Err(Refusal::Dead(why)) => {
            // The grant is over. Do not try it again: that only risks more.
            tracing::warn!(server, "MCP grant refused on refresh: {why}");
            forget(paths, server)?;
            bail!(super::NeedsLogin { server: server.to_string(), url: g2.resource.clone() });
        }
        Err(Refusal::Other(e)) => Err(e),
    }
}

enum Refusal {
    /// invalid_grant / invalid_client: the user has to sign in again.
    Dead(String),
    Other(anyhow::Error),
}

async fn refresh(g: &Grant) -> std::result::Result<Value, Refusal> {
    let mut form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", g.refresh_token.clone()),
        ("client_id", g.client_id.clone()),
        ("resource", g.resource.clone()),
    ];
    if !g.client_secret.is_empty() {
        form.push(("client_secret", g.client_secret.clone()));
    }
    let resp = http()
        .map_err(Refusal::Other)?
        .post(&g.token_endpoint)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await
        .map_err(|e| Refusal::Other(anyhow!("reaching {}: {e}", g.token_endpoint)))?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if status.is_success() && body.get("access_token").and_then(Value::as_str).is_some() {
        return Ok(body);
    }
    let error = body.get("error").and_then(Value::as_str).unwrap_or("");
    if matches!(error, "invalid_grant" | "invalid_client" | "unauthorized_client") {
        return Err(Refusal::Dead(error.to_string()));
    }
    Err(Refusal::Other(anyhow!("refreshing the token failed: HTTP {status} {error}")))
}

/// Take a token response into the grant.
fn apply(g: &mut Grant, t: &Value) {
    let s = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    g.access_token = s("access_token");
    // Rotation: a new refresh token replaces the old; none sent means the old stands.
    if !s("refresh_token").is_empty() {
        g.refresh_token = s("refresh_token");
    }
    g.expires_at = t.get("expires_in").and_then(Value::as_i64).map(|n| now_secs() + n).unwrap_or(0);
    let account = [s("workspace_name"), s("email_domain")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
    if !account.is_empty() {
        g.account = account;
    }
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("narsil/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

// ---------------------------------------------------------------------------
// Discovery

/// What the server and its authorization server publish.
#[derive(Debug)]
pub struct Discovered {
    pub resource: String,
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: String,
    pub scope: String,
}

/// `resource_metadata="..."` and `scope="..."` from a WWW-Authenticate header.
fn challenge_param(header: &str, key: &str) -> Option<String> {
    let at = header.find(&format!("{key}="))? + key.len() + 1;
    let rest = &header[at..];
    if let Some(quoted) = rest.strip_prefix('"') {
        quoted.split('"').next().map(String::from)
    } else {
        rest.split([',', ' ']).next().map(String::from)
    }
}

/// The well-known URL for `suffix` under a URL with a path, RFC 8414 style:
/// https://host/well-known/suffix/path.
fn well_known(url: &Url, suffix: &str) -> String {
    let path = url.path().trim_end_matches('/');
    format!("{}://{}/.well-known/{suffix}{path}", url.scheme(), url.authority())
}

pub async fn discover(mcp_url: &str) -> Result<Discovered> {
    let http = http()?;
    let url = Url::parse(mcp_url).with_context(|| format!("{mcp_url} is not a URL"))?;
    // An unauthorised request is answered with where to look.
    let probe = http
        .post(mcp_url)
        .header("Accept", "application/json, text/event-stream")
        .json(&json!({ "jsonrpc": "2.0", "id": 0, "method": "ping" }))
        .send()
        .await
        .with_context(|| format!("reaching {mcp_url}"))?;
    let challenge = probe.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    // A server may answer some requests without a token and want one only to
    // call a tool (Google's do), so a server that does not refuse the probe
    // still needs OAuth if it publishes where to get a token.
    let refused = probe.status() == reqwest::StatusCode::UNAUTHORIZED;
    let mut candidates = Vec::new();
    if let Some(m) = challenge_param(&challenge, "resource_metadata") {
        candidates.push(m);
    }
    candidates.push(well_known(&url, "oauth-protected-resource"));
    candidates.push(format!("{}://{}/.well-known/oauth-protected-resource", url.scheme(), url.authority()));
    let mut prm = None;
    for c in &candidates {
        if let Ok(r) = http.get(c).send().await {
            if r.status().is_success() {
                if let Ok(v) = r.json::<Value>().await {
                    prm = Some(v);
                    break;
                }
            }
        }
    }
    if prm.is_none() && !refused {
        bail!("{mcp_url} did not ask to be signed in to (HTTP {}), so it needs no OAuth", probe.status());
    }
    // Servers from before RFC 9728 put the authorization server at their own origin.
    let origin = format!("{}://{}", url.scheme(), url.authority());
    let (resource, issuer, mut scope) = match &prm {
        Some(v) => (
            v.get("resource").and_then(Value::as_str).unwrap_or(mcp_url).to_string(),
            v.get("authorization_servers").and_then(|a| a.get(0)).and_then(Value::as_str).unwrap_or(&origin).to_string(),
            v.get("scopes_supported").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default(),
        ),
        None => (mcp_url.to_string(), origin.clone(), String::new()),
    };
    if let Some(s) = challenge_param(&challenge, "scope") {
        scope = s;
    }
    let issuer_url = Url::parse(&issuer).with_context(|| format!("authorization server {issuer} is not a URL"))?;
    let mut meta = None;
    for c in [well_known(&issuer_url, "oauth-authorization-server"), well_known(&issuer_url, "openid-configuration"), format!("{}/.well-known/openid-configuration", issuer.trim_end_matches('/'))] {
        if let Ok(r) = http.get(&c).send().await {
            if r.status().is_success() {
                if let Ok(v) = r.json::<Value>().await {
                    meta = Some(v);
                    break;
                }
            }
        }
    }
    let meta = meta.ok_or_else(|| anyhow!("{issuer} publishes no OAuth metadata"))?;
    let s = |k: &str| meta.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    if s("issuer").trim_end_matches('/') != issuer.trim_end_matches('/') {
        bail!("the authorization server's metadata names a different issuer ({} instead of {issuer})", s("issuer"));
    }
    if let Some(methods) = meta.get("code_challenge_methods_supported").and_then(Value::as_array) {
        if !methods.iter().any(|m| m == "S256") {
            bail!("{issuer} does not support PKCE with S256");
        }
    }
    if s("authorization_endpoint").is_empty() || s("token_endpoint").is_empty() {
        bail!("{issuer} publishes no authorization or token endpoint");
    }
    Ok(Discovered {
        resource,
        issuer: s("issuer"),
        authorization_endpoint: s("authorization_endpoint"),
        token_endpoint: s("token_endpoint"),
        registration_endpoint: s("registration_endpoint"),
        scope,
    })
}

// ---------------------------------------------------------------------------
// Signing in

fn random_bytes<const N: usize>() -> [u8; N] {
    use std::io::Read;
    let mut buf = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).expect("/dev/urandom is readable");
    buf
}

pub fn base64url(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 3);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..chunk.len() + 1 {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

pub fn pkce_challenge(verifier: &str) -> String {
    base64url(&Sha256::digest(verifier.as_bytes()))
}

/// Sign in to a remote server: the user approves in a browser and the code
/// comes back to a listener on the loopback interface. `scopes` are asked
/// for in place of what the server names, when given. `show` is told the URL
/// to open, in case no browser could be started.
pub async fn login(paths: &Paths, server: &str, mcp_url: &str, scopes: &[String], show: impl Fn(&str)) -> Result<Grant> {
    let d = discover(mcp_url).await?;
    let own = grant(paths, server).filter(|g| g.own_client && !g.client_id.is_empty());
    let previous = own.clone().or_else(|| grant(paths, server).filter(|g| g.issuer == d.issuer && !g.client_id.is_empty()));

    // Reuse the port registered before, so the registration still fits; else any free port.
    let wanted = previous.as_ref().and_then(|g| Url::parse(&g.redirect_uri).ok()).and_then(|u| u.port()).unwrap_or(0);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", wanted)).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    // A client of the user's own may allow any loopback port but no path
    // (Google's desktop clients), so it is sent back to the root.
    let path = if own.is_some() { "/" } else { "/callback" };
    let redirect_uri = format!("http://127.0.0.1:{}{path}", listener.local_addr()?.port());

    let (client_id, client_secret) = match (&own, previous.as_ref().filter(|g| g.redirect_uri == redirect_uri)) {
        (Some(g), _) | (None, Some(g)) => (g.client_id.clone(), g.client_secret.clone()),
        (None, None) => register(&d, &redirect_uri).await.map_err(|e| {
            if d.registration_endpoint.is_empty() {
                anyhow!(
                    "{e}. Make a client for narsil there and give it: narsil mcp login {server} --client-file <file> \
                     (or --client-id and --client-secret)"
                )
            } else {
                e
            }
        })?,
    };
    let scope = if scopes.is_empty() { d.scope.clone() } else { scopes.join(" ") };

    let verifier = base64url(&random_bytes::<32>());
    let state = base64url(&random_bytes::<24>());
    let mut auth_url = Url::parse(&d.authorization_endpoint)?;
    {
        let mut q = auth_url.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &d.resource);
        if !scope.is_empty() {
            q.append_pair("scope", &scope);
        }
        if is_google(&d.issuer) {
            // Without these Google gives no refresh token, and the sign-in lasts an hour.
            q.append_pair("access_type", "offline").append_pair("prompt", "consent");
        }
    }
    show(auth_url.as_str());
    open_browser(auth_url.as_str());

    let params = tokio::time::timeout(Duration::from_secs(600), wait_for_callback(&listener, path))
        .await
        .map_err(|_| anyhow!("nobody came back from the browser within 10 minutes"))??;
    if params.get("state") != Some(&state) {
        bail!("the answer from the browser does not match this sign-in (state differs)");
    }
    if let Some(e) = params.get("error") {
        bail!("sign-in refused: {e} {}", params.get("error_description").map(String::as_str).unwrap_or(""));
    }
    if let Some(iss) = params.get("iss") {
        if iss.trim_end_matches('/') != d.issuer.trim_end_matches('/') {
            bail!("the answer came from an unexpected authorization server ({iss})");
        }
    }
    let code = params.get("code").ok_or_else(|| anyhow!("no authorization code came back"))?;

    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code.clone()),
        ("redirect_uri", redirect_uri.clone()),
        ("client_id", client_id.clone()),
        ("code_verifier", verifier),
        ("resource", d.resource.clone()),
    ];
    if !client_secret.is_empty() {
        form.push(("client_secret", client_secret.clone()));
    }
    let resp = http()?.post(&d.token_endpoint).header("Accept", "application/json").form(&form).send().await?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() || body.get("access_token").and_then(Value::as_str).is_none() {
        bail!("exchanging the code for a token failed: HTTP {status} {}", body.get("error").and_then(Value::as_str).unwrap_or(""));
    }
    let mut g = Grant {
        resource: d.resource,
        issuer: d.issuer,
        token_endpoint: d.token_endpoint,
        client_id,
        client_secret,
        redirect_uri,
        own_client: own.is_some(),
        ..Default::default()
    };
    apply(&mut g, &body);
    let _lock = FileLock::take(paths).await?;
    put(paths, server, g.clone())?;
    Ok(g)
}

/// Dynamic client registration as a public client.
async fn register(d: &Discovered, redirect_uri: &str) -> Result<(String, String)> {
    if d.registration_endpoint.is_empty() {
        bail!("{} does not let clients register themselves, so narsil cannot sign in to it", d.issuer);
    }
    let resp = http()?
        .post(&d.registration_endpoint)
        .header("Accept", "application/json")
        .json(&json!({
            "client_name": "narsil",
            "client_uri": "https://github.com/AlexsJones/narsil",
            "redirect_uris": [redirect_uri],
            // A loopback redirect: OIDC servers default to "web" and may refuse it.
            "application_type": "native",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none"
        }))
        .send()
        .await?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    let id = body.get("client_id").and_then(Value::as_str).filter(|_| status.is_success());
    let Some(id) = id else { bail!("registering narsil with {} failed: HTTP {status} {body}", d.issuer) };
    Ok((id.to_string(), body.get("client_secret").and_then(Value::as_str).unwrap_or("").to_string()))
}

/// Open a URL in the browser of this machine, if it has one.
pub fn open_browser(url: &str) {
    if cfg!(test) {
        return;
    }
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// Serve the loopback redirect until the browser arrives at `path`.
async fn wait_for_callback(listener: &tokio::net::TcpListener, path: &str) -> Result<BTreeMap<String, String>> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]);
        let target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("").to_string();
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else { continue };
        let params: BTreeMap<String, String> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        // At the root a browser also asks for /favicon.ico and the like: only an answer will do.
        if url.path() != path || (path == "/" && !(params.contains_key("code") || params.contains_key("error"))) {
            let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            continue;
        }
        let message = if params.contains_key("code") {
            "narsil is signed in. You can close this tab."
        } else {
            "Sign-in did not complete. Go back to the terminal to see why."
        };
        let page = format!("<!doctype html><meta charset=utf-8><title>narsil</title><p style=\"font:16px system-ui;margin:3em\">{message}</p>");
        let _ = sock
            .write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}", page.len()).as_bytes())
            .await;
        return Ok(params);
    }
}

#[cfg(test)]
pub fn tests_put(paths: &Paths, server: &str, g: Grant) {
    put(paths, server, g).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_is_known_by_its_issuer() {
        assert!(is_google("https://accounts.google.com") && is_google("https://accounts.google.com/"));
        assert!(!is_google("https://mcp.notion.com") && !is_google("https://accounts.google.com.evil.test"));
    }

    #[test]
    fn a_client_file_from_googles_console_is_read() {
        let dir = std::env::temp_dir().join(format!("narsil-client-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let desktop = dir.join("desktop.json");
        std::fs::write(&desktop, r#"{"installed":{"client_id":"123.apps.googleusercontent.com","project_id":"p","client_secret":"GOCSPX-x","redirect_uris":["http://localhost"]}}"#).unwrap();
        assert_eq!(read_client_file(&desktop).unwrap(), ("123.apps.googleusercontent.com".to_string(), "GOCSPX-x".to_string()));
        let web = dir.join("web.json");
        std::fs::write(&web, r#"{"web":{"client_id":"9.apps.googleusercontent.com","client_secret":"s"}}"#).unwrap();
        assert!(format!("{:#}", read_client_file(&web).unwrap_err()).contains("Desktop app"));
        let junk = dir.join("junk.json");
        std::fs::write(&junk, r#"{"hello":1}"#).unwrap();
        assert!(format!("{:#}", read_client_file(&junk).unwrap_err()).contains("no client_id"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pkce_matches_the_rfc_example() {
        // RFC 7636, appendix B.
        assert_eq!(pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn challenge_parameters_are_read() {
        let h = r#"Bearer realm="OAuth", resource_metadata="https://mcp.notion.com/.well-known/oauth-protected-resource/mcp", scope="default""#;
        assert_eq!(challenge_param(h, "resource_metadata").as_deref(), Some("https://mcp.notion.com/.well-known/oauth-protected-resource/mcp"));
        assert_eq!(challenge_param(h, "scope").as_deref(), Some("default"));
        assert_eq!(challenge_param("Bearer error=invalid_token, scope=x", "error").as_deref(), Some("invalid_token"));
        let u = Url::parse("https://mcp.example.com/v1/mcp").unwrap();
        assert_eq!(well_known(&u, "oauth-protected-resource"), "https://mcp.example.com/.well-known/oauth-protected-resource/v1/mcp");
    }
}
