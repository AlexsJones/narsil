//! The phone gateway: how an app on another device reaches the daemon.
//!
//! The daemon's own socket is a file only its user can open. This is a second
//! door, closed until `narsil phone on`: a WebSocket on the loopback address,
//! put on the tailnet by `tailscale serve`, which brings the encryption and
//! keeps everybody off the tailnet out. It is not the only lock. Every program
//! on this machine, and any page in its browser, can reach a loopback port, so
//! whoever connects says first who they are, with a token given to one phone
//! when it was paired and kept here only as a hash.
//!
//! Past that the conversation is the socket's own (`proto.rs`), by the same
//! code, less what [`admit`] refuses. A phone can have the agent do anything
//! the agent can do; what it cannot do is what would outlast it being
//! forgotten, or take away the asking that stands between the two.
//!
//! docs/phone.md says all of this to whoever writes the other end.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio_tungstenite::tungstenite::Message as Frame;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_util::sync::CancellationToken;

use crate::config::Paths;
use crate::daemon::{Reach, converse};
use crate::engine::Engine;
use crate::proto::Command;
use crate::util::now;

/// What the two ends have to agree on. Raised when a change would break an app in use;
/// a command or a field more is not one.
pub const PROTOCOL: u32 = 1;

/// How long a code can be used for.
const CODE_LASTS: Duration = Duration::from_secs(5 * 60);
/// How long a connection has to say who it is.
const HELLO_WITHIN: Duration = Duration::from_secs(10);
/// A phone is pinged this often, and given up on after three that went unanswered: one that
/// has left the network says nothing of it.
const PING_EVERY: Duration = Duration::from_secs(25);
/// The most connections at once, those that have not said who they are among them.
const MOST: usize = 16;
/// The largest message taken: a few photographs, at the size a model is sent.
const LARGEST: usize = 24 * 1024 * 1024;

/// A phone that has been paired.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Phone {
    pub id: String,
    pub name: String,
    /// The SHA-256 of its token. The token is 32 random bytes, so there is nothing to guess it from.
    hash: String,
    pub paired_at: i64,
    pub last_seen: i64,
}

fn file(paths: &Paths) -> std::path::PathBuf {
    paths.data_dir.join("phones.json")
}

pub fn phones(paths: &Paths) -> Result<Vec<Phone>> {
    match std::fs::read(file(paths)) {
        Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("reading {}", file(paths).display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", file(paths).display())),
    }
}

/// Written whole or not at all, and never readable by anybody else.
fn save(paths: &Paths, phones: &[Phone]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let (to, part) = (file(paths), file(paths).with_extension("part"));
    let _ = std::fs::remove_file(&part);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part).with_context(|| format!("writing {}", part.display()))?;
    f.write_all(&serde_json::to_vec_pretty(phones)?)?;
    f.sync_all()?;
    std::fs::rename(&part, &to).with_context(|| format!("writing {}", to.display()))
}

fn random() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    // Nothing stands in for this: a token from the clock would be one to guess.
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).context("no randomness to make a token from")?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

/// What the daemon holds of the gateway while it runs.
#[derive(Default)]
pub struct Gateway {
    inner: Mutex<Inner>,
    /// The phones file is read, changed and written by one at a time.
    writing: Mutex<()>,
    changed: Notify,
}

#[derive(Default)]
struct Inner {
    /// Listening here now.
    port: Option<u16>,
    /// Why it is not, when it should be.
    trouble: String,
    /// The one code that can be used, hashed, and when it was made.
    code: Option<(String, Instant)>,
    /// What each open connection is ended by, under its phone.
    open: HashMap<u64, (String, CancellationToken)>,
    next: u64,
}

impl Gateway {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// config.toml was changed: see to it now and not at the next look.
    pub fn poke(&self) {
        self.changed.notify_one();
    }

    fn connected(&self, phone: &str) -> usize {
        self.inner().open.values().filter(|(id, _)| id == phone).count()
    }

    /// How things stand, for whoever is at this machine.
    pub fn status(&self, paths: &Paths, on: bool, port: u16) -> Result<Value> {
        let (listening, trouble) = {
            let inner = self.inner();
            (inner.port, inner.trouble.clone())
        };
        let phones: Vec<Value> = phones(paths)?
            .iter()
            .map(|p| json!({ "id": p.id, "name": p.name, "paired_at": p.paired_at, "last_seen": p.last_seen, "connected": self.connected(&p.id) > 0 }))
            .collect();
        Ok(json!({ "on": on, "port": port, "listening": listening.is_some(), "trouble": trouble, "phones": phones }))
    }

    /// A code to pair one phone with. The last one made is the only one that works.
    pub fn code(&self) -> Result<String> {
        let code = random()?[..32].to_string();
        self.inner().code = Some((hash(&code), Instant::now()));
        Ok(code)
    }

    fn pair(&self, paths: &Paths, code: &str, name: &str) -> Result<(Phone, String)> {
        {
            let mut inner = self.inner();
            let good = inner.code.as_ref().is_some_and(|(h, made)| made.elapsed() < CODE_LASTS && *h == hash(code));
            if !good {
                bail!("that code is not good any more: make another with `narsil phone pair`");
            }
            // Used once, whatever comes of it.
            inner.code = None;
        }
        let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        let token = random()?;
        let phone = Phone {
            id: crate::util::new_id(),
            name: if name.trim().is_empty() { "a phone".into() } else { name.trim().to_string() },
            hash: hash(&token),
            paired_at: now(),
            last_seen: now(),
        };
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = phones(paths)?;
        all.push(phone.clone());
        save(paths, &all)?;
        Ok((phone, token))
    }

    fn known(&self, paths: &Paths, token: &str) -> Result<Option<Phone>> {
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = phones(paths)?;
        let given = hash(token);
        // Hashes are compared, so how long it takes says nothing of a token.
        let Some(phone) = all.iter_mut().find(|p| p.hash == given) else { return Ok(None) };
        phone.last_seen = now();
        let phone = phone.clone();
        save(paths, &all)?;
        Ok(Some(phone))
    }

    /// Forget a phone, by its id or its name, and hang up on it.
    pub fn forget(&self, paths: &Paths, which: &str) -> Result<Phone> {
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = phones(paths)?;
        let hits: Vec<usize> = all.iter().enumerate().filter(|(_, p)| p.id == which || p.name.eq_ignore_ascii_case(which)).map(|(i, _)| i).collect();
        let gone = match hits.as_slice() {
            [] => bail!("no phone {which:?} is paired (see `narsil phone`)"),
            [one] => all.remove(*one),
            _ => bail!("{} phones are called {which:?}: say which by its id (see `narsil phone`)", hits.len()),
        };
        save(paths, &all)?;
        for (id, end) in self.inner().open.values() {
            if *id == gone.id {
                end.cancel();
            }
        }
        Ok(gone)
    }

    /// Note a connection as open, if its phone is still one of ours: it may have been
    /// forgotten between saying who it was and now.
    fn opened(&self, paths: &Paths, phone: &str, end: &CancellationToken) -> Result<u64> {
        let _one = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        if !phones(paths)?.iter().any(|p| p.id == phone) {
            bail!("this phone is not paired any more");
        }
        let mut inner = self.inner();
        inner.next += 1;
        let n = inner.next;
        inner.open.insert(n, (phone.to_string(), end.clone()));
        Ok(n)
    }

    fn closed(&self, n: u64) {
        self.inner().open.remove(&n);
    }
}

/// Keep the gateway as config.toml has it, for as long as the daemon runs.
pub async fn run(engine: Arc<Engine>, shutdown: CancellationToken, started: Instant) {
    let wanted = |engine: &Engine| {
        let cfg = engine.cfg();
        cfg.phone.enabled.then_some(cfg.phone.port)
    };
    loop {
        // It is looked at again every so often because config.toml is also edited by hand.
        let pause = || async {
            tokio::select! {
                _ = engine.phone.changed.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(3)) => {}
            }
        };
        let Some(port) = wanted(&engine) else {
            engine.phone.inner().trouble.clear();
            tokio::select! { _ = shutdown.cancelled() => return, _ = pause() => continue }
        };
        let listener = match TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
            Ok(l) => l,
            Err(e) => {
                let trouble = format!("cannot listen on 127.0.0.1:{port}: {e}");
                if engine.phone.inner().trouble != trouble {
                    tracing::warn!("phone: {trouble}");
                }
                engine.phone.inner().trouble = trouble;
                tokio::select! { _ = shutdown.cancelled() => return, _ = pause() => continue }
            }
        };
        tracing::info!("phone: listening on 127.0.0.1:{port}");
        {
            let mut inner = engine.phone.inner();
            inner.port = Some(port);
            inner.trouble.clear();
        }
        let end = shutdown.child_token();
        let room = Arc::new(Semaphore::new(MOST));
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let Ok(seat) = room.clone().try_acquire_owned() else { continue };
                        let (engine, end, shutdown) = (engine.clone(), end.child_token(), shutdown.clone());
                        tokio::spawn(async move {
                            let _seat = seat;
                            if let Err(e) = serve(&engine, stream, end, shutdown, started).await {
                                tracing::debug!("phone: {e:#}");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::warn!("phone: accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                },
                _ = pause() => if wanted(&engine) != Some(port) { break },
                _ = shutdown.cancelled() => break,
            }
        }
        // Turned off is off: whoever is connected is hung up on.
        end.cancel();
        engine.phone.inner().port = None;
        if shutdown.is_cancelled() {
            return;
        }
        tracing::info!("phone: no longer listening");
    }
}

/// The first thing a phone says.
#[derive(Deserialize, Default)]
#[serde(default)]
struct Hello {
    protocol: u32,
    token: String,
    /// To be paired, in place of a token: the code it was shown, and what to call it.
    code: String,
    name: String,
}

/// Who this is, and what to answer. The refusal is said with a word the app can act on.
fn greet(engine: &Engine, text: &str) -> std::result::Result<(Phone, Value), Value> {
    let no = |why: &str, error: String| json!({ "ok": false, "why": why, "error": error, "protocol": PROTOCOL });
    let hello: Hello = serde_json::from_str(text).map_err(|_| no("hello", "the first message has to say who is connecting".into()))?;
    if hello.protocol != PROTOCOL {
        return Err(no("protocol", format!("this narsil speaks version {PROTOCOL} of the phone protocol, and the app version {}: update the older of them", hello.protocol)));
    }
    let (phone, token) = if hello.code.is_empty() {
        match engine.phone.known(&engine.paths, &hello.token) {
            Ok(Some(phone)) => (phone, None),
            Ok(None) => return Err(no("unpaired", "this phone is not paired with this narsil".into())),
            Err(e) => return Err(no("trouble", format!("{e:#}"))),
        }
    } else {
        let (phone, token) = engine.phone.pair(&engine.paths, &hello.code, &hello.name).map_err(|e| no("code", format!("{e:#}")))?;
        tracing::info!(phone = phone.id, "phone: paired");
        (phone, Some(token))
    };
    let mut yes = json!({ "ok": true, "protocol": PROTOCOL, "version": crate::VERSION, "computer": computer(), "phone": { "id": phone.id, "name": phone.name } });
    if let Some(token) = token {
        yes["token"] = json!(token);
    }
    Ok((phone, yes))
}

fn computer() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer outlives the call and its length is given.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    let name = String::from_utf8_lossy(buf.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
    let name = name.trim_end_matches(".local").to_string();
    if ok && !name.is_empty() { name } else { "narsil".into() }
}

async fn serve(engine: &Arc<Engine>, stream: TcpStream, end: CancellationToken, shutdown: CancellationToken, started: Instant) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let limits = WebSocketConfig::default().max_message_size(Some(LARGEST)).max_frame_size(Some(LARGEST));
    let arrival = async {
        let mut ws = tokio_tungstenite::accept_async_with_config(stream, Some(limits)).await?;
        loop {
            match ws.next().await {
                Some(Ok(Frame::Text(text))) => return Ok((ws, text.to_string())),
                Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => {}
                Some(Ok(_)) | None => bail!("left without saying who it was"),
                Some(Err(e)) => return Err(e.into()),
            }
        }
    };
    let (mut ws, hello) = tokio::select! {
        r = tokio::time::timeout(HELLO_WITHIN, arrival) => r.context("did not say who it was in time")??,
        _ = end.cancelled() => return Ok(()),
    };
    let greeted = {
        let engine = engine.clone();
        tokio::task::spawn_blocking(move || greet(&engine, &hello)).await?
    };
    let (phone, yes) = match greeted {
        Ok(known) => known,
        Err(no) => {
            ws.send(Frame::text(no.to_string())).await?;
            let _ = ws.close(None).await;
            bail!("refused: {}", no["why"].as_str().unwrap_or_default());
        }
    };
    let n = engine.phone.opened(&engine.paths, &phone.id, &end)?;
    tracing::info!(phone = phone.id, "phone: connected");
    let r = talk(engine, ws, yes, &end, shutdown, started).await;
    engine.phone.closed(n);
    tracing::info!(phone = phone.id, "phone: disconnected");
    r
}

async fn talk(
    engine: &Arc<Engine>,
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    yes: Value,
    end: &CancellationToken,
    shutdown: CancellationToken,
    started: Instant,
) -> Result<()> {
    let (mut write, read) = ws.split();
    write.send(Frame::text(yes.to_string())).await?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let heard = Arc::new(Mutex::new(Instant::now()));

    let writer = {
        let (heard, end) = (heard.clone(), end.clone());
        tokio::spawn(async move {
            let mut ping = tokio::time::interval(PING_EVERY);
            loop {
                let frame = tokio::select! {
                    line = out_rx.recv() => match line {
                        Some(line) => Frame::text(line),
                        None => break,
                    },
                    _ = ping.tick() => {
                        if heard.lock().unwrap_or_else(|e| e.into_inner()).elapsed() > PING_EVERY * 3 {
                            break;
                        }
                        Frame::Ping(Default::default())
                    }
                    _ = end.cancelled() => break,
                };
                // One that has stopped taking what it is sent would have it pile up here.
                match tokio::time::timeout(PING_EVERY * 2, write.send(frame)).await {
                    Ok(Ok(())) => {}
                    _ => break,
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), write.close()).await;
            // Nothing can be said to it any more, so nothing more is listened to.
            end.cancel();
        })
    };

    let lines = read
        .take_while(|frame| std::future::ready(frame.is_ok()))
        .filter_map(move |frame| {
            *heard.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            std::future::ready(match frame {
                Ok(Frame::Text(text)) => Some(text.to_string()),
                _ => None,
            })
        })
        .take_until(end.clone().cancelled_owned());
    converse(engine.clone(), Box::pin(lines), out_tx, Reach::Phone, shutdown, started).await;
    let _ = writer.await;
    Ok(())
}

/// Whether a phone may ask for this. Every command is named, so that one added to the
/// protocol is not a phone's until somebody has said that it is.
pub fn admit(cmd: &Command) -> Result<()> {
    let here = |cwd: &str| {
        if crate::remote::is_remote(cwd) || (Path::new(cwd).is_absolute() && Path::new(cwd).is_dir()) { Ok(()) } else { bail!("there is no directory {cwd} on the computer") }
    };
    match cmd {
        Command::Ping
        | Command::Status
        | Command::SessionList { .. }
        | Command::SessionSearch { .. }
        | Command::SessionRead { .. }
        | Command::SessionRename { .. }
        | Command::SessionDelete { .. }
        | Command::Approvals
        | Command::Attach { .. }
        | Command::Interrupt { .. }
        | Command::Resume { .. }
        | Command::SetModel { .. }
        | Command::Models
        | Command::Compact { .. }
        | Command::GoalAction { .. } => Ok(()),
        Command::SessionCreate { cwd, .. } | Command::GoalAdd { cwd, .. } => here(cwd),
        // A path is one on the computer, which would put any picture there in front of the model.
        Command::Send { images, .. } if !images.is_empty() => bail!("a phone sends its pictures themselves (`pictures`), not paths to them"),
        Command::Send { .. } => Ok(()),
        // Yes and no are a phone's to say. Not being asked again is settled at the computer.
        Command::Approve { decision, .. } if decision == "always" => bail!("\"always\" can only be said at the computer"),
        Command::Approve { .. } => Ok(()),
        Command::SetMode { mode, .. } if mode != "ask" => bail!("turning the asking off can only be done at the computer"),
        Command::SetMode { .. } => Ok(()),
        Command::SessionGet { .. } => bail!("a phone reads a session a part at a time: session_read"),
        Command::Shutdown
        | Command::Reload
        | Command::SetDir { .. }
        | Command::SetPlace { .. }
        | Command::Shell { .. }
        | Command::ShellStop { .. }
        | Command::SshHosts
        | Command::SshOpen { .. }
        | Command::SshSave { .. }
        | Command::SshRemove { .. }
        | Command::WorkClear { .. }
        | Command::SetConfigModel { .. }
        | Command::McpServers
        | Command::Activity { .. }
        | Command::McpAction { .. }
        | Command::McpAdd { .. }
        | Command::McpCall { .. }
        | Command::PhoneStatus
        | Command::PhoneTurn { .. }
        | Command::PhonePair
        | Command::PhoneForget { .. } => bail!("that can only be done at the computer"),
    }
}

/// Mask what is shaped like a secret in everything a phone is sent, as the TUI does in what it shows.
pub fn masked(v: &mut Value) {
    match v {
        Value::String(s) => {
            let (text, n) = crate::secrets::mask(s);
            if n > 0 {
                *s = text;
            }
        }
        Value::Array(list) => list.iter_mut().for_each(masked),
        Value::Object(map) => map.values_mut().for_each(masked),
        _ => {}
    }
}

// ---- the tailnet, from this machine ----------------------------------------------

/// The `tailscale` command: on the PATH, or inside the Mac's application.
fn tailscale() -> Option<std::path::PathBuf> {
    let named = std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join("tailscale")).find(|p| p.is_file()));
    named.or_else(|| Some(std::path::PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale")).filter(|p| p.is_file()))
}

async fn ask_tailscale(args: &[&str]) -> Result<String> {
    let program = tailscale().context("tailscale is not installed here (https://tailscale.com/download)")?;
    let asked = tokio::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    // Serve waits for somebody to turn HTTPS on for the tailnet, at an address it prints.
    let out = tokio::time::timeout(Duration::from_secs(20), asked).await.context("tailscale did not answer; run the command yourself to see what it is waiting for")??;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// This machine's name on the tailnet, out of `tailscale status --json`.
fn name_in(status: &str) -> Result<String> {
    let v: Value = serde_json::from_str(status).context("tailscale's status could not be read")?;
    let state = v["BackendState"].as_str().unwrap_or_default();
    if state != "Running" {
        bail!("tailscale is not connected (it says {state:?}): sign in to it first");
    }
    let name = v["Self"]["DNSName"].as_str().unwrap_or_default().trim_end_matches('.');
    if name.is_empty() {
        bail!("this machine has no name on the tailnet: turn MagicDNS on in tailscale's admin console");
    }
    Ok(name.to_string())
}

pub async fn tailnet_name() -> Result<String> {
    name_in(&ask_tailscale(&["status", "--json"]).await?)
}

/// The command that puts the gateway on the tailnet, and the one that takes it off.
pub fn serve_args(port: u16, on: bool) -> Vec<String> {
    let https = format!("--https={port}");
    if on { vec!["serve".into(), "--bg".into(), https, format!("http://127.0.0.1:{port}")] } else { vec!["serve".into(), https, "off".into()] }
}

pub async fn on_tailnet(port: u16, on: bool) -> Result<()> {
    let args = serve_args(port, on);
    ask_tailscale(&args.iter().map(String::as_str).collect::<Vec<_>>()).await.map(drop)
}

/// What the QR code says: where to connect, and the code to be paired by.
pub fn link(host: &str, port: u16, code: &str) -> String {
    format!("narsil://pair?host={host}&port={port}&code={code}")
}

/// A QR code for a terminal, two modules to a character. Its colours are given, since one
/// drawn in the terminal's own is inside out on a dark one, and some cameras will not read that.
pub fn qr(text: &str) -> Result<String> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::L).map_err(|e| anyhow::anyhow!("making the QR code: {e}"))?;
    let (width, dark) = (code.width() as i64, code.to_colors());
    let at = |x: i64, y: i64| (0..width).contains(&x) && (0..width).contains(&y) && dark[(y * width + x) as usize] == qrcode::Color::Dark;
    let mut out = String::new();
    for y in (-2..width + 2).step_by(2) {
        out.push_str("\x1b[38;2;0;0;0;48;2;255;255;255m");
        for x in -2..width + 2 {
            out.push(match (at(x, y), at(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn somewhere() -> (std::path::PathBuf, Paths) {
        let dir = std::env::temp_dir().join(format!("narsil-phone-{}-{}", std::process::id(), crate::util::new_id()));
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        paths.ensure().unwrap();
        (dir, paths)
    }

    #[test]
    fn a_code_pairs_one_phone_and_its_token_is_not_kept() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, paths) = somewhere();
        let g = Gateway::default();
        assert!(g.pair(&paths, "", "x").is_err(), "no code has been made");
        let old = g.code().unwrap();
        let code = g.code().unwrap();
        assert!(g.pair(&paths, &old, "x").is_err(), "only the last code made works");
        let (phone, token) = g.pair(&paths, &code, " Alex's\n iPhone ").unwrap();
        assert_eq!(phone.name, "Alex's iPhone");
        assert!(g.pair(&paths, &code, "another").is_err(), "a code is used once");

        let kept = std::fs::read_to_string(file(&paths)).unwrap();
        assert!(!kept.contains(&token) && !kept.contains(&code));
        assert_eq!(std::fs::metadata(file(&paths)).unwrap().permissions().mode() & 0o777, 0o600);

        assert_eq!(g.known(&paths, &token).unwrap().unwrap().id, phone.id);
        assert!(g.known(&paths, "").unwrap().is_none());
        assert!(g.known(&paths, &phone.hash).unwrap().is_none(), "what is in the file does not open the door");

        let end = CancellationToken::new();
        g.opened(&paths, &phone.id, &end).unwrap();
        g.forget(&paths, "alex's iphone").unwrap();
        assert!(end.is_cancelled(), "a phone that is forgotten is hung up on");
        assert!(g.known(&paths, &token).unwrap().is_none());
        assert!(g.opened(&paths, &phone.id, &end).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_code_does_not_last() {
        let (dir, paths) = somewhere();
        let g = Gateway::default();
        let code = g.code().unwrap();
        let Some(long_ago) = Instant::now().checked_sub(CODE_LASTS) else { return };
        g.inner().code.as_mut().unwrap().1 = long_ago;
        assert!(g.pair(&paths, &code, "x").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_phone_says_yes_and_no_but_does_not_end_the_asking() {
        let s = || "s".to_string();
        let yes = |c: Command| assert!(admit(&c).is_ok(), "{c:?}");
        let no = |c: Command| assert!(admit(&c).is_err(), "{c:?}");
        yes(Command::Approve { id: s(), decision: "allow".into() });
        yes(Command::Approve { id: s(), decision: "deny".into() });
        no(Command::Approve { id: s(), decision: "always".into() });
        yes(Command::SetMode { session: s(), mode: "ask".into() });
        no(Command::SetMode { session: s(), mode: "auto".into() });
        yes(Command::Send { session: s(), text: "hi".into(), images: vec![], pictures: vec![] });
        no(Command::Send { session: s(), text: "hi".into(), images: vec!["/etc/a.png".into()], pictures: vec![] });
        no(Command::Shell { session: None, place: "/".into(), command: "ls".into(), id: s(), auth_sock: String::new() });
        no(Command::PhonePair);
        no(Command::Shutdown);
        yes(Command::SessionCreate { cwd: std::env::temp_dir().to_string_lossy().into_owned(), title: None, model: None });
        no(Command::SessionCreate { cwd: "/no/such/place".into(), title: None, model: None });
        no(Command::SessionCreate { cwd: "tmp".into(), title: None, model: None });
    }

    #[test]
    fn what_a_phone_is_sent_is_masked_and_still_json() {
        let key = format!("ghp_{}", "a1B2".repeat(9));
        let mut v = json!({ "ok": true, "n": 3, "data": [{ "text": format!("token \"{key}\" here") }] });
        masked(&mut v);
        let said = v.to_string();
        assert!(!said.contains(&key) && said.contains("masked by narsil"), "{said}");
        assert_eq!(v["n"], 3);
    }

    #[test]
    fn the_tailnet_name_is_read_out_of_the_status() {
        assert_eq!(name_in(r#"{"BackendState":"Running","Self":{"DNSName":"mac.tail1234.ts.net."}}"#).unwrap(), "mac.tail1234.ts.net");
        for (status, says) in [
            (r#"{"BackendState":"NeedsLogin","Self":{"DNSName":"mac.ts.net."}}"#, "not connected"),
            (r#"{"BackendState":"Running","Self":{"DNSName":""}}"#, "MagicDNS"),
            ("nonsense", "could not be read"),
        ] {
            assert!(format!("{:#}", name_in(status).unwrap_err()).contains(says), "{status}");
        }
    }

    #[test]
    fn a_link_fits_a_terminal_as_a_qr_code() {
        let drawn = qr(&link("a-rather-long-computer-name.tail1234.ts.net", 4517, &"f".repeat(32))).unwrap();
        let lines: Vec<&str> = drawn.lines().collect();
        assert!(lines.len() <= 30, "{} lines", lines.len());
        let width = |l: &str| l.chars().filter(|c| " █▀▄".contains(*c)).count();
        assert!(lines.iter().all(|l| width(l) == width(lines[0])));
    }
}
