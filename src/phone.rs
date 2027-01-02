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
use std::io::IsTerminal;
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
    /// The session each open connection last opened or spoke in, as the phone named it.
    at: HashMap<u64, String>,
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
        let mut inner = self.inner();
        inner.open.remove(&n);
        inner.at.remove(&n);
    }

    /// Note what a connection asked, where that says which session its phone is in: the one
    /// it opened last, or spoke in.
    fn asked(&self, n: u64, line: &str) {
        let Ok(asked) = serde_json::from_str::<crate::proto::Request>(line) else { return };
        let session = match asked.cmd {
            Command::Attach { id } => id,
            Command::Send { session, .. } => session,
            _ => return,
        };
        self.inner().at.insert(n, session);
    }

    /// The phones connected now, for whoever is at this machine to be shown: each one's name
    /// and the session it is in (empty where it has opened none), a phone once however many
    /// connections it has.
    pub fn here(&self, paths: &Paths) -> Vec<(String, String)> {
        let open: Vec<(u64, String)> = {
            let inner = self.inner();
            let mut open: Vec<(u64, String)> = inner.open.iter().map(|(n, (phone, _))| (*n, phone.clone())).collect();
            // The latest connection of a phone is where it is.
            open.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            open
        };
        if open.is_empty() {
            return Vec::new();
        }
        let known = phones(paths).unwrap_or_default();
        let mut here: Vec<(String, String, String)> = Vec::new();
        for (n, id) in open {
            let at = self.inner().at.get(&n).cloned().unwrap_or_default();
            match here.iter_mut().find(|(seen, ..)| *seen == id) {
                Some(row) if row.2.is_empty() => row.2 = at,
                Some(_) => {}
                None => here.push((id.clone(), known.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_else(|| "a phone".into()), at)),
            }
        }
        here.sort_by(|a, b| a.1.cmp(&b.1));
        here.into_iter().map(|(_, name, at)| (name, at)).collect()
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
    let r = talk(engine, ws, yes, n, &end, shutdown, started).await;
    engine.phone.closed(n);
    tracing::info!(phone = phone.id, "phone: disconnected");
    r
}

async fn talk(
    engine: &Arc<Engine>,
    ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    yes: Value,
    n: u64,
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

    let noting = engine.clone();
    let lines = read
        .take_while(|frame| std::future::ready(frame.is_ok()))
        .filter_map(move |frame| {
            *heard.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            std::future::ready(match frame {
                Ok(Frame::Text(text)) => {
                    noting.phone.asked(n, &text);
                    Some(text.to_string())
                }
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
        | Command::Resend { .. }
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
    run_tailscale(&program, args, Run::AsIs, Duration::from_secs(20)).await
}

/// How to run `tailscale`. `AsIs` is this account. The rest are for the one
/// time it refuses, and a person has to say so.
enum Run {
    AsIs,
    /// Passwordless. Fails at once if a password would be asked.
    SudoN,
    /// The system password dialog, on a machine that has a screen.
    Pkexec,
    /// A prompt in this terminal. Not for the TUI: it has the terminal already.
    Sudo,
}

async fn run_tailscale(program: &std::path::Path, args: &[&str], how: Run, wait: Duration) -> Result<String> {
    let mut cmd = match how {
        Run::AsIs => tokio::process::Command::new(program),
        Run::SudoN => {
            let mut c = tokio::process::Command::new("sudo");
            c.arg("-n").arg(program);
            c
        }
        Run::Pkexec => {
            // Its own agent asks in the terminal, which is the TUI's when there is one: only
            // the dialog of the desktop is wanted, and failing that, sudo is tried in its turn.
            let mut c = tokio::process::Command::new("pkexec");
            c.arg("--disable-internal-agent").arg(program);
            c
        }
        Run::Sudo => {
            let mut c = tokio::process::Command::new("sudo");
            c.arg(program);
            c
        }
    };
    cmd.args(args).kill_on_drop(true);
    // A prompt in the terminal has to be seen, and the password is read from the
    // terminal, not from a pipe. Capturing that would hide the question.
    if matches!(how, Run::Sudo) {
        cmd.stdin(std::process::Stdio::inherit()).stdout(std::process::Stdio::inherit()).stderr(std::process::Stdio::inherit());
        let status = tokio::time::timeout(wait, cmd.status()).await.context("tailscale did not answer; run the command yourself to see what it is waiting for")??;
        if !status.success() {
            bail!("sudo did not change tailscale");
        }
        return Ok(String::new());
    }
    // The others have nothing to read, and a closed stdin stops one that would sit there.
    cmd.stdin(std::process::Stdio::null());
    let out = tokio::time::timeout(wait, cmd.output()).await.context("tailscale did not answer; run the command yourself to see what it is waiting for")??;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Tailscale said this account may not change it. What it tells you to run, once,
/// is `sudo tailscale set --operator=$USER`.
fn needs_operator(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("access denied") || e.contains("checkprefs") || e.contains("set --operator")
}

fn account() -> Result<String> {
    let name = std::env::var("USER").unwrap_or_default();
    let name = if !name.is_empty() {
        name
    } else {
        let out = std::process::Command::new("id").arg("-un").output()?;
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.') {
        bail!("this account has no name tailscale can be told");
    }
    Ok(name)
}

/// The one command that makes later `tailscale serve` need no password.
fn operator_command(user: &str) -> String {
    format!("sudo tailscale set --operator={user}")
}

fn graphical() -> bool {
    // A Mac has its screen unless it is being reached from another machine.
    if cfg!(target_os = "macos") {
        return std::env::var_os("SSH_CONNECTION").is_none() && std::env::var_os("SSH_TTY").is_none();
    }
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn have(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(name).is_file()))
}

/// This account was not made tailscale's operator: why, and the one command left for a
/// person to run. The window and the TUI show that command on a line of its own.
#[derive(Debug)]
pub struct NotOperator {
    pub why: String,
    pub command: String,
}

impl std::fmt::Display for NotOperator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}. Run this once, then turn phones on again:\n\n    {}\n", self.why, self.command)
    }
}

impl std::error::Error for NotOperator {}

fn prompt_failed(said: &str, user: &str) -> NotOperator {
    let why = if cancelled(said) {
        "the password prompt was cancelled".to_string()
    } else if said.is_empty() {
        "tailscale was not changed".to_string()
    } else {
        said.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or(said).trim_end_matches('.').to_string()
    };
    NotOperator { why, command: operator_command(user) }
}

/// Make this account tailscale's operator, so `serve` can be run as the user from
/// then on. A password is asked only when nothing quieter will do.
async fn grant_operator(tty: bool) -> Result<()> {
    let user = account()?;
    let program = tailscale().context("tailscale is not installed here (https://tailscale.com/download)")?;
    // The form tailscale itself prints: `set --operator=$USER`.
    let flag = format!("--operator={user}");
    let set = ["set", flag.as_str()];
    let wait = Duration::from_secs(180);
    if run_tailscale(&program, &set, Run::SudoN, Duration::from_secs(20)).await.is_ok() {
        return Ok(());
    }
    if graphical() && have("pkexec") {
        match run_tailscale(&program, &set, Run::Pkexec, wait).await {
            Ok(_) => return Ok(()),
            Err(e) => {
                let said = format!("{e:#}");
                // Cancelled or refused: do not ask a second time in the terminal.
                // A dialog that could not be shown may still be asked there.
                if cancelled(&said) || !tty {
                    return Err(anyhow::Error::new(prompt_failed(&said, &user)));
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if graphical() {
        return mac_admin(&program, &set).await.map_err(|e| anyhow::Error::new(prompt_failed(&format!("{e:#}"), &user)));
    }
    if tty && std::io::stdin().is_terminal() {
        return run_tailscale(&program, &set, Run::Sudo, wait).await.map(drop).map_err(|e| anyhow::Error::new(prompt_failed(&format!("{e:#}"), &user)));
    }
    Err(prompt_failed("no password prompt could be shown", &user).into())
}

fn cancelled(said: &str) -> bool {
    let lower = said.to_ascii_lowercase();
    lower.contains("dismiss") || lower.contains("not authorized") || lower.contains("cancel")
}

/// A single shell word. The Mac path can contain spaces; the account name cannot.
#[cfg(target_os = "macos")]
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
async fn mac_admin(program: &std::path::Path, args: &[&str]) -> Result<()> {
    let line = std::iter::once(shell_quote(&program.display().to_string())).chain(args.iter().copied().map(shell_quote)).collect::<Vec<_>>().join(" ");
    let escaped = line.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("do shell script \"{escaped}\" with administrator privileges");
    let asked = tokio::process::Command::new("osascript").args(["-e", &script]).stdin(std::process::Stdio::null()).kill_on_drop(true).output();
    let out = tokio::time::timeout(Duration::from_secs(180), asked).await.context("the password prompt was not answered")??;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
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

/// Put the gateway on the tailnet, or take it off. True when this call is the
/// one that made this account tailscale's operator.
///
/// `tailscale serve` is refused until then. The first time, that is asked for:
/// a password dialog where there is a screen, sudo in a terminal where there
/// is not. `tty` is whether this terminal may be used to ask. The window and
/// the TUI pass false, because they already have the screen.
pub async fn on_tailnet(port: u16, on: bool) -> Result<bool> {
    put(port, on, std::io::stdin().is_terminal()).await
}

async fn put(port: u16, on: bool, tty: bool) -> Result<bool> {
    let args = serve_args(port, on);
    let as_str: Vec<&str> = args.iter().map(String::as_str).collect();
    match ask_tailscale(&as_str).await {
        Ok(_) => Ok(false),
        // Only to turn it on: nobody is asked for a password to take away what is not served.
        Err(e) if on && needs_operator(&format!("{e:#}")) => {
            grant_operator(tty).await?;
            ask_tailscale(&as_str).await.context("this account can now tell tailscale, but putting narsil on the tailnet still failed")?;
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// What the QR code says: where to connect, and the code to be paired by.
pub fn link(host: &str, port: u16, code: &str) -> String {
    format!("narsil://pair?host={host}&port={port}&code={code}")
}

/// The dark modules of the QR code that says `text`, a row at a time, with the clear border
/// of two around it that a camera looks for.
pub fn modules(text: &str) -> Result<Vec<Vec<bool>>> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::L).map_err(|e| anyhow::anyhow!("making the QR code: {e}"))?;
    let (width, dark) = (code.width() as i64, code.to_colors());
    let at = |x: i64, y: i64| (0..width).contains(&x) && (0..width).contains(&y) && dark[(y * width + x) as usize] == qrcode::Color::Dark;
    Ok((-2..width + 2).map(|y| (-2..width + 2).map(|x| at(x, y)).collect()).collect())
}

/// The code as lines of text, two modules to a character: to be drawn black on white.
pub fn qr_rows(text: &str) -> Result<Vec<String>> {
    let grid = modules(text)?;
    let row = |upper: &[bool], lower: Option<&Vec<bool>>| -> String {
        upper
            .iter()
            .enumerate()
            .map(|(x, up)| match (*up, lower.is_some_and(|l| l[x])) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            })
            .collect()
    };
    Ok(grid.chunks(2).map(|pair| row(&pair[0], pair.get(1))).collect())
}

/// A QR code for a terminal. Its colours are given, since one drawn in the terminal's own is
/// inside out on a dark one, and some cameras will not read that.
pub fn qr(text: &str) -> Result<String> {
    Ok(qr_rows(text)?.iter().map(|row| format!("\x1b[38;2;0;0;0;48;2;255;255;255m{row}\x1b[0m\n")).collect())
}

/// The code as a picture, for a page to show: black on white whatever the page's colours.
pub fn qr_svg(text: &str) -> Result<String> {
    let grid = modules(text)?;
    let side = grid.len();
    let mut path = String::new();
    for (y, row) in grid.iter().enumerate() {
        for (x, _) in row.iter().enumerate().filter(|(_, dark)| **dark) {
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    Ok(format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {side} {side}' width='{px}' height='{px}' shape-rendering='crispEdges'><rect width='{side}' height='{side}' fill='white'/><path d='{path}' fill='black'/></svg>",
        px = side * 6
    ))
}

// ---- /phone: the same from inside narsil, in the TUI and in the window --------------

/// What came of `/phone`: what to say of it, how things stand now, and a link to pair by
/// when one was asked for.
pub struct Answer {
    pub said: String,
    pub status: Value,
    pub link: Option<String>,
    /// Commands left for whoever is at the machine to run, each with what it is for. They are
    /// shown apart from the words, whole, and to be copied at a touch: never inside a sentence.
    pub commands: Vec<(String, String)>,
}

/// The commands tailscale names when it refuses: it puts each in quotes, as in
/// `Use 'sudo tailscale serve ...'`. Failing any, the one narsil would have run.
fn to_run(refusal: &str, ours: String) -> Vec<(String, String)> {
    let mut named: Vec<String> = refusal.split('\'').skip(1).step_by(2).map(str::trim).filter(|q| q.contains("tailscale ")).map(str::to_string).collect();
    named.dedup();
    if named.is_empty() {
        named.push(ours);
    }
    named
        .into_iter()
        .map(|cmd| {
            let what = if cmd.contains("--operator") { "Or this once, and tailscale needs no sudo from then on" } else { "Run this in a terminal" };
            (what.to_string(), cmd)
        })
        .collect()
}

/// What tailscale said, short of the commands in it: those are shown on their own.
fn refusal_said(refusal: &str) -> String {
    let first = refusal.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it did not say why");
    first.trim_end_matches(['.', ':']).to_string()
}

/// `/phone [on | off | pair | forget <phone>]`, as `narsil phone` does each: alone, how things stand.
pub async fn asked(conn: &crate::client::Conn, arg: &str) -> Result<Answer> {
    let port_of = |v: &Value| v["port"].as_u64().unwrap_or_default() as u16;
    let by_hand = |port: u16, on: bool| format!("tailscale {}", serve_args(port, on).join(" "));
    let (word, rest) = arg.trim().split_once(' ').map(|(w, r)| (w, r.trim())).unwrap_or((arg.trim(), ""));
    let (mut said, mut link, mut commands) = (String::new(), None, Vec::new());
    match (word, rest) {
        ("" | "status", "") => {}
        ("on", "") => {
            let now = conn.call(Command::PhoneTurn { on: true }).await?;
            if let Some(why) = now["trouble"].as_str().filter(|t| !t.is_empty()) {
                bail!("{why}. Another port can be given in config.toml, under [phone]");
            }
            let port = port_of(&now);
            // The window and the TUI have the screen. A sudo prompt in it would fight them;
            // a dialog is used instead, and only a terminal of its own may ask in place.
            said = match put(port, true, false).await {
                Ok(false) => "Paired phones can connect now, over your tailnet.".into(),
                Ok(true) => "Paired phones can connect now, over your tailnet. This account can tell tailscale itself from now on, so it will not ask again.".into(),
                Err(e) => match e.downcast_ref::<NotOperator>() {
                    Some(not) => {
                        commands = vec![("Run this once in a terminal, then /phone on again".to_string(), not.command.clone())];
                        format!("One step is left. narsil is listening, but this account may not tell tailscale to serve it ({}).", not.why)
                    }
                    None => {
                        let refusal = format!("{e:#}");
                        commands = to_run(&refusal, by_hand(port, true));
                        format!("One step is left. narsil is listening, but tailscale did not put it on your tailnet ({}).", refusal_said(&refusal))
                    }
                },
            };
        }
        ("off", "") => {
            let now = conn.call(Command::PhoneTurn { on: false }).await?;
            let port = port_of(&now);
            said = match put(port, false, false).await {
                Ok(_) => "Off: no phone can connect. Those that are paired stay so.".into(),
                Err(e) => {
                    commands = to_run(&format!("{e:#}"), by_hand(port, false));
                    "Off: no phone can connect. If tailscale was serving it, it still is, to nobody.".into()
                }
            };
        }
        ("pair", "") => {
            if conn.call(Command::PhoneStatus).await?["listening"] != json!(true) {
                bail!("phones cannot connect yet: /phone on lets them, and then /phone pair");
            }
            // Before a code is made: one that cannot be shown would only replace one that was.
            let host = tailnet_name().await.context("finding this machine's name on the tailnet")?;
            let got = conn.call(Command::PhonePair).await?;
            link = Some(self::link(&host, port_of(&got), got["code"].as_str().unwrap_or_default()));
            said = "Scan this in the narsil app. It works once, for five minutes, and lets that phone have the agent do anything it can do here.".into();
        }
        ("forget", who) if !who.is_empty() => {
            let gone = conn.call(Command::PhoneForget { phone: who.to_string() }).await?;
            said = format!("Forgot {}: it is cut off, and cannot come back without pairing again.", gone["name"].as_str().unwrap_or(who));
        }
        _ => bail!("/phone shows how things stand; /phone on, /phone off, /phone pair and /phone forget <phone> change them"),
    }
    Ok(Answer { said, status: conn.call(Command::PhoneStatus).await?, link, commands })
}

/// How things stand, in a line: whether phones can connect.
pub fn standing(status: &Value) -> String {
    match (status["on"].as_bool(), status["trouble"].as_str().unwrap_or_default()) {
        (Some(true), "") => format!("On: narsil is listening for paired phones, at 127.0.0.1:{}", status["port"]),
        (Some(true), why) => format!("On, but {why}"),
        _ => "Off: no phone can connect".into(),
    }
}

/// The phones that are paired: each one's id, its name, and when it was last here.
pub fn paired(status: &Value) -> Vec<(String, String, String)> {
    let phones = status["phones"].as_array().cloned().unwrap_or_default();
    phones
        .iter()
        .map(|p| {
            let seen = if p["connected"] == true { "connected".to_string() } else { format!("seen {} ago", crate::util::fmt_age(p["last_seen"].as_i64().unwrap_or(0))) };
            (p["id"].as_str().unwrap_or_default().to_string(), p["name"].as_str().unwrap_or_default().to_string(), seen)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_is_the_same_in_a_terminal_a_window_and_a_page() {
        let link = link("box.tail0000.ts.net", 4517, "0123456789abcdef0123456789abcdef");
        let grid = modules(&link).unwrap();
        let side = grid.len();
        assert!(grid.iter().all(|row| row.len() == side), "square");
        // The clear border, and the corner a camera finds the code by.
        assert!(grid[0].iter().chain(&grid[1]).all(|dark| !dark) && grid.iter().all(|row| !row[0] && !row[1]));
        assert!(grid[2][2..9].iter().all(|dark| *dark));
        let rows = qr_rows(&link).unwrap();
        assert_eq!(rows.len(), side.div_ceil(2));
        assert!(rows.iter().all(|row| row.chars().count() == side));
        assert_eq!(qr(&link).unwrap().lines().count(), rows.len());
        let svg = qr_svg(&link).unwrap();
        let dark = grid.iter().flatten().filter(|d| **d).count();
        assert_eq!(svg.matches("h1v1h-1z").count(), dark);
        assert!(svg.contains(&format!("viewBox='0 0 {side} {side}'")) && svg.contains("fill='white'"));
    }

    #[test]
    fn the_commands_tailscale_names_are_taken_out_of_what_it_said() {
        let refusal = "Access denied: serve config denied\n\nUse 'sudo tailscale serve --bg --https=4517 http://127.0.0.1:4517'.\nTo not require root, use 'sudo tailscale set --operator=$USER' once.";
        let found = to_run(refusal, "tailscale serve --bg --https=4517 http://127.0.0.1:4517".into());
        assert_eq!(found.len(), 2);
        assert_eq!(found[0], ("Run this in a terminal".to_string(), "sudo tailscale serve --bg --https=4517 http://127.0.0.1:4517".to_string()));
        assert_eq!(found[1].1, "sudo tailscale set --operator=$USER");
        assert!(found[1].0.contains("no sudo"));
        assert_eq!(refusal_said(refusal), "Access denied: serve config denied");
        // It named none: the one narsil would have run.
        let ours = to_run("tailscale is not installed here", "tailscale serve --https=4517 off".into());
        assert_eq!(ours, vec![("Run this in a terminal".to_string(), "tailscale serve --https=4517 off".to_string())]);
        assert_eq!(refusal_said("\n"), "it did not say why");
    }

    #[test]
    fn how_things_stand_is_said_in_a_line_and_a_row_a_phone() {
        assert_eq!(standing(&json!({ "on": false, "port": 4517, "trouble": "" })), "Off: no phone can connect");
        assert_eq!(standing(&json!({ "on": true, "port": 4517, "trouble": "" })), "On: narsil is listening for paired phones, at 127.0.0.1:4517");
        assert_eq!(standing(&json!({ "on": true, "port": 4517, "trouble": "the port is taken" })), "On, but the port is taken");
        let phones = paired(&json!({ "phones": [{ "id": "p1", "name": "Alex's phone", "last_seen": now(), "connected": true }] }));
        assert_eq!(phones, vec![("p1".to_string(), "Alex's phone".to_string(), "connected".to_string())]);
        assert!(paired(&json!({})).is_empty());
    }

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
        yes(Command::Resend { session: s(), text: String::new() });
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
    fn only_a_refusal_to_change_tailscale_is_asked_for() {
        let said = "Access denied: checkprefs access denied\n\nUse 'sudo tailscale set --operator=axjns'.\nTo not require root, use 'sudo tailscale set --operator=$USER' once.";
        assert!(needs_operator(said));
        assert!(!needs_operator("tailscale is not connected (it says \"NeedsLogin\"): sign in to it first"));
        assert!(!needs_operator("tailscale is not installed here"));
        assert!(cancelled("Request dismissed") && cancelled("Not authorized") && !cancelled("a password is required"));
        assert_eq!(operator_command("axjns"), "sudo tailscale set --operator=axjns");
        assert!(prompt_failed("Request dismissed", "axjns").why.contains("cancelled") && prompt_failed("Request dismissed", "axjns").command == "sudo tailscale set --operator=axjns");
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
