//! The daemon: owns the engine, serves clients over a Unix socket, supervises
//! goals, and on start recovers whatever the previous instance left unfinished.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

use crate::config::{Config, Paths};
use crate::engine::{Decision, Engine};
use crate::goals;
use crate::logln;
use crate::proto::{Asked, Command, Envelope, Event, Request, ServerMsg, SessionRow};
use crate::store::Store;
use crate::util::first_line;

/// Take the single-instance lock. The file stays locked for the life of the process.
fn lock_pid_file(paths: &Paths) -> Result<std::fs::File> {
    use std::io::Write;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.pid_file())
        .with_context(|| format!("opening {}", paths.pid_file().display()))?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("another narsil daemon is already running");
    }
    file.set_len(0)?;
    (&file).write_all(format!("{}\n", std::process::id()).as_bytes())?;
    Ok(file)
}

/// Decide what to do with sessions the previous instance left mid-run.
fn recover(engine: &Arc<Engine>) -> Result<()> {
    let crashed = engine.store.mark_running_as_interrupted()?;
    if !crashed.is_empty() {
        tracing::warn!("recovery: {} session(s) were running when the previous daemon died", crashed.len());
    }
    // A command the dead daemon started has nobody watching it. Stop it now,
    // not only when its session is continued, which for a chat may be never.
    let mut stopped = 0;
    for (rowid, name, state) in engine.store.running_tool_states()? {
        if name == "bash" && crate::tools::shell::kill_orphan(&state) {
            engine.store.tool_call_mark_stopped(rowid)?;
            stopped += 1;
        }
    }
    if stopped > 0 {
        tracing::warn!("recovery: stopped {stopped} command(s) left running by the previous daemon");
    }
    let interrupted = engine.store.interrupted_sessions()?;
    let resume_chats = engine.cfg().daemon.resume_interrupted_chats;
    for s in interrupted {
        match s.kind.as_str() {
            // Goals are restarted by the supervisor; subagents by their parent's tool call.
            "goal" | "subagent" => {}
            _ if resume_chats => {
                tracing::info!(session = %s.id, "recovery: resuming this chat session ({})", first_line(&s.title, 60));
                engine.start_run(&s.id);
            }
            _ => tracing::info!(session = %s.id, "recovery: this chat session is waiting for /continue ({})", first_line(&s.title, 60)),
        }
    }
    Ok(())
}

pub async fn run(paths: Paths) -> Result<()> {
    paths.ensure()?;
    let _lock = lock_pid_file(&paths)?;
    let cfg = Config::load(&paths)?;
    let store = Store::open(&paths.db_file())?;
    // After the database is open, because recorded spans go into it.
    let telemetry = crate::telemetry::init(crate::telemetry::Role::Daemon, &paths, &cfg);
    crate::telemetry::log_panics();
    let engine = Engine::new(paths.clone(), cfg, store);
    logln!("narsil daemon {} starting (pid {})", env!("CARGO_PKG_VERSION"), std::process::id());
    if !engine.cfg().is_configured() {
        logln!("no model configured yet; run `narsil setup`");
    }

    let socket = paths.socket();
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).with_context(|| format!("binding {}", socket.display()))?;
    let _ = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600));

    recover(&engine)?;

    let shutdown = CancellationToken::new();
    let supervisor = tokio::spawn(goals::supervise(engine.clone(), shutdown.clone()));
    tokio::spawn(watch_memory(engine.clone(), shutdown.clone()));
    // MCP servers: connect and bring their tool lists up to date. Sessions use the
    // cached lists meanwhile, so nothing waits on a slow server.
    engine.sync_mcp();
    // A vault on a network drive takes seconds to read through cold. Do it now,
    // out of the way, so the first request does not wait for it.
    let cfg = engine.cfg();
    tokio::task::spawn_blocking(move || {
        if let Some(vault) = crate::obsidian::Vault::open(&cfg) {
            let began = Instant::now();
            let n = vault.warm();
            tracing::info!("obsidian: read {n} notes in {} ms", began.elapsed().as_millis());
        }
    });
    let started = Instant::now();
    let phone = tokio::spawn(crate::phone::run(engine.clone(), shutdown.clone(), started));

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    logln!("listening on {}", socket.display());
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    tokio::spawn(serve_client(engine.clone(), stream, shutdown.clone(), started));
                }
                Err(e) => tracing::warn!("accept failed: {e}"),
            },
            _ = sigterm.recv() => { logln!("SIGTERM"); break; }
            _ = sigint.recv() => { logln!("SIGINT"); break; }
            _ = shutdown.cancelled() => break,
        }
    }

    logln!("shutting down: suspending active work");
    shutdown.cancel();
    engine.shutdown().await;
    let _ = supervisor.await;
    let _ = phone.await;
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(paths.pid_file());
    logln!("stopped");
    telemetry.flush();
    Ok(())
}

/// Keep the memory index in step with the notes: pick up edits made in an
/// editor, and write out entries held while the folder was away. Says what it
/// did, and says a problem once rather than every pass.
async fn watch_memory(engine: Arc<Engine>, shutdown: CancellationToken) {
    let mut last_said = String::new();
    loop {
        let pass = {
            let engine = engine.clone();
            tokio::task::spawn_blocking(move || crate::memory::refresh(&engine.store, &engine.cfg(), &engine.paths)).await
        };
        if let Ok(r) = pass {
            if r.changed() {
                logln!("memory: {}", r.summary());
            }
            // The work notes too: an item edited or added by hand reaches whoever is watching.
            let work = {
                let engine = engine.clone();
                tokio::task::spawn_blocking(move || crate::work::refresh(&engine.store, &engine.cfg(), &engine.paths)).await
            };
            let mut work_trouble = String::new();
            if let Ok(w) = work {
                if w.changed() {
                    logln!("work: {} notes read, {} removed, {} held changes written", w.indexed, w.removed, w.flushed);
                }
                for project in &w.projects {
                    engine.emit_work(project);
                }
                goals::resume_answered(&engine);
                work_trouble = if w.available { w.problems.join("; ") } else { w.why.clone() };
            }
            let trouble = if r.available { r.problems.join("; ") } else { r.why.clone() };
            let trouble = [trouble, work_trouble].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("; ");
            if trouble != last_said {
                if !trouble.is_empty() {
                    tracing::warn!("notes: {trouble}");
                } else if !last_said.is_empty() {
                    logln!("notes: the folders are reachable again and nothing is wrong with them");
                }
                last_said = trouble;
            }
        }
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(std::time::Duration::from_secs(engine.cfg().memory.rescan_secs.clamp(1, 3600))) => {}
        }
    }
}

/// Where a client is: with a file on this machine that only its user can open, or on a phone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    Here,
    Phone,
}

async fn serve_client(engine: Arc<Engine>, stream: UnixStream, shutdown: CancellationToken, started: Instant) {
    let (read, mut write) = stream.into_split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() || write.write_all(b"\n").await.is_err() {
                break;
            }
        }
    });
    let lines = futures_util::stream::unfold(BufReader::new(read).lines(), |mut lines| async move {
        match lines.next_line().await {
            Ok(Some(line)) => Some((line, lines)),
            _ => None,
        }
    });
    converse(engine, Box::pin(lines), out_tx, Reach::Here, shutdown, started).await;
    let _ = writer.await;
}

/// The conversation with a client, whatever it comes over: `lines` are what it says, and
/// what it is told goes to `out_tx`. Over when `lines` are.
/// The phones connected now and the session each is in, by that session's id and the id of
/// the session it is a subagent of: what a window marks with.
fn phones_here(engine: &Engine) -> Vec<Value> {
    let store = &engine.store;
    engine
        .phone
        .here(&engine.paths)
        .into_iter()
        .map(|(name, at)| {
            let session = if at.is_empty() { None } else { store.resolve_session(&at).ok().and_then(|id| store.require_session(&id).ok()) };
            json!({ "name": name, "session": session.as_ref().map(|s| s.id.as_str()).unwrap_or(""), "root": session.as_ref().map(|s| s.root_id.as_str()).unwrap_or("") })
        })
        .collect()
}

pub async fn converse(
    engine: Arc<Engine>,
    mut lines: impl futures_util::Stream<Item = String> + Unpin,
    out_tx: mpsc::UnboundedSender<String>,
    reach: Reach,
    shutdown: CancellationToken,
    started: Instant,
) {
    let attached: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    // What leaves this machine has what is shaped like a secret taken out first.
    let hide = { let engine = engine.clone(); move || reach == Reach::Phone && engine.cfg().permissions.mask_secrets };

    // Forward events for the attached session tree, plus global ones.
    let pusher = {
        let mut events = engine.events.subscribe();
        let attached = attached.clone();
        let out_tx = out_tx.clone();
        let hide = hide.clone();
        tokio::spawn(async move {
            loop {
                let envelope = match events.recv().await {
                    Ok(e) => e,
                    Err(broadcast::error::RecvError::Lagged(n)) => Envelope {
                        root: String::new(),
                        session: String::new(),
                        agent: None,
                        event: Event::Notice {
                            level: "warn".into(),
                            text: format!("display fell behind and skipped {n} updates; reopen the session to refresh"),
                        },
                    },
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                let wanted = envelope.root.is_empty()
                    || attached.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(envelope.root.as_str())
                    // A phone shows what is at work and what waits for an answer, wherever that is.
                    || reach == Reach::Phone && matches!(envelope.event, Event::Approval { .. } | Event::ApprovalDone { .. } | Event::RunState { .. });
                if !wanted {
                    continue;
                }
                // A client shows an image's name; its bytes stay here.
                let envelope = match envelope {
                    Envelope { root, session, agent, event: Event::Message { msg } } => {
                        Envelope { root, session, agent, event: Event::Message { msg: msg.for_client() } }
                    }
                    other => other,
                };
                let Ok(line) = written(&ServerMsg::Push(envelope), hide()) else { continue };
                if out_tx.send(line).is_err() {
                    break;
                }
            }
        })
    };

    // The tool call this client is waiting on, to stop it once nobody wants its answer.
    let mut calling: Option<CancellationToken> = None;
    while let Some(line) = futures_util::StreamExt::next(&mut lines).await {
        if line.trim().is_empty() {
            continue;
        }
        let asked = serde_json::from_str::<Request>(&line);
        if let Ok(Request { id, cmd }) = &asked
            && reach == Reach::Phone
            && let Err(e) = crate::phone::admit(cmd)
        {
            let no = ServerMsg::Reply { id: *id, ok: false, data: Value::Null, error: format!("{e:#}") };
            if let Ok(text) = serde_json::to_string(&no) {
                let _ = out_tx.send(text);
            }
            continue;
        }
        let reply = match asked {
            // A tool may take minutes; the client's other requests are not held up behind it.
            Ok(Request { id, cmd: Command::McpCall { server, tool, input } }) => {
                // One at a time: a window shows one answer, so a call made after another
                // (a refresh, another page, another window) leaves the first unwanted.
                if let Some(earlier) = calling.take() {
                    earlier.cancel();
                }
                let cancel = CancellationToken::new();
                calling = Some(cancel.clone());
                let (engine, out_tx) = (engine.clone(), out_tx.clone());
                tokio::spawn(async move {
                    let reply = match mcp_call(&engine, server, tool, input, cancel).await {
                        Ok(data) => ServerMsg::Reply { id, ok: true, data, error: String::new() },
                        Err(e) => ServerMsg::Reply { id, ok: false, data: Value::Null, error: format!("{e:#}") },
                    };
                    if let Ok(text) = serde_json::to_string(&reply) {
                        let _ = out_tx.send(text);
                    }
                });
                continue;
            }
            // A command of the user's own runs as long as it runs; the rest is not held up behind it.
            Ok(Request { id, cmd: Command::Shell { session, place, command, id: name, auth_sock } }) => {
                let (engine, out_tx) = (engine.clone(), out_tx.clone());
                tokio::spawn(async move {
                    let reply = match user_shell(&engine, session, place, command, name, auth_sock).await {
                        Ok(data) => ServerMsg::Reply { id, ok: true, data, error: String::new() },
                        Err(e) => ServerMsg::Reply { id, ok: false, data: Value::Null, error: format!("{e:#}") },
                    };
                    if let Ok(text) = serde_json::to_string(&reply) {
                        let _ = out_tx.send(text);
                    }
                });
                continue;
            }
            Ok(req) => {
                let id = req.id;
                match handle(&engine, req.cmd, &attached, &shutdown, started).await {
                    Ok(data) => ServerMsg::Reply { id, ok: true, data, error: String::new() },
                    Err(e) => ServerMsg::Reply { id, ok: false, data: Value::Null, error: format!("{e:#}") },
                }
            }
            Err(e) => ServerMsg::Reply { id: 0, ok: false, data: Value::Null, error: format!("bad request: {e}") },
        };
        let Ok(text) = written(&reply, hide()) else { continue };
        if out_tx.send(text).is_err() {
            break;
        }
    }
    if let Some(call) = calling {
        call.cancel();
    }
    pusher.abort();
}

fn written(msg: &ServerMsg, hide: bool) -> serde_json::Result<String> {
    if !hide {
        return serde_json::to_string(msg);
    }
    let mut v = serde_json::to_value(msg)?;
    crate::phone::masked(&mut v);
    serde_json::to_string(&v)
}

/// A session with everything a client shows beside it, and these of its messages.
fn session_shown(engine: &Engine, id: &str, messages: Vec<crate::types::StoredMessage>) -> Result<Value> {
    let store = &engine.store;
    let session = store.require_session(id)?;
    let goal = match &session.goal_id {
        Some(g) => store.goal_get(g)?,
        None => None,
    };
    Ok(json!({
        "messages": messages.into_iter().map(|m| m.for_client()).collect::<Vec<_>>(),
        "approvals": engine.pending_approvals(&session.root_id),
        "running": engine.is_running(id),
        "queued": store.pending_count(id)?,
        "work": crate::work::load(store, Some(&crate::context::project_dir(&session.cwd)))?,
        "work_anchors": crate::work::anchors(store, id)?,
        "agents": engine.agents(&session.root_id),
        "goal": goal,
        "session": session,
    }))
}

async fn phone_status(engine: &Engine) -> Result<Value> {
    let cfg = engine.cfg();
    engine.phone.status(&engine.paths, cfg.phone.enabled, cfg.phone.port)
}

/// Run a shell command for the user (`Command::Shell`): where the session is,
/// and into its transcript when the agent is not in the middle of something.
async fn user_shell(engine: &Arc<Engine>, session: Option<String>, place: String, command: String, id: String, auth_sock: String) -> Result<Value> {
    crate::remote::set_agent(&engine.paths, &auth_sock);
    let session = match session {
        Some(given) => Some(engine.store.require_session(&engine.store.resolve_session(&given)?)?),
        None => None,
    };
    let place = session.as_ref().map(|s| s.cwd.clone()).unwrap_or(place);
    let out = crate::tools::shell::by_user(engine, &place, &command, &id).await?;
    let noted = match &session {
        Some(s) => engine.note_user_command(&s.id, &crate::tools::shell::user_note(&place, &command, &out.content))?,
        None => false,
    };
    Ok(json!({ "output": out.content, "is_error": out.is_error, "noted": noted }))
}

/// Call an MCP server's tool for the user, outside any session (`Command::McpCall`).
///
/// There is no session to ask in, so only what needs no asking is called: see
/// [`crate::pack::may_call`].
async fn mcp_call(engine: &Arc<Engine>, server: String, tool: String, input: Value, cancel: CancellationToken) -> Result<Value> {
    let cfg = engine.cfg();
    if let Err(e) = crate::pack::may_call(&engine.paths, &cfg, &server, &tool) {
        // What the server marks read-only is known once its tools have been listed. Not
        // yet listed (the daemon has just started), they are asked for before refusing.
        let listed = crate::mcp::lookup(&cfg, &crate::mcp::exposed_name(&server, &tool)).is_some();
        let pack_server = cfg.mcp.servers.get(&server).is_some_and(|s| s.enabled && !s.pack.is_empty());
        if listed || !pack_server {
            return Err(e);
        }
        let _ = crate::mcp::refresh(&engine.paths, &cfg, &server).await;
        crate::pack::may_call(&engine.paths, &cfg, &server, &tool)?;
    }
    let input = if input.is_object() { input } else { json!({}) };
    // Nobody is in a session to answer a server's question here, so it is declined.
    let ask = |_form: crate::mcp::Form| -> futures_util::future::BoxFuture<'static, Option<crate::mcp::Reply>> { Box::pin(async { None }) };
    tracing::info!(server, tool, "tool called for the user");
    let r = crate::mcp::call(&engine.paths, &cfg, &server, &tool, input, &cancel, &ask).await.map_err(crate::mcp::explained)?;
    Ok(json!({ "text": r.text, "is_error": r.is_error, "structured": r.structured }))
}

async fn handle(
    engine: &Arc<Engine>,
    cmd: Command,
    attached: &Arc<Mutex<Option<String>>>,
    shutdown: &CancellationToken,
    started: Instant,
) -> Result<Value> {
    let store = &engine.store;
    if !matches!(cmd, Command::Ping) {
        // The command's name and whose it is about, not its contents: those can be a whole prompt.
        let name = format!("{cmd:?}");
        let (session, goal) = match &cmd {
            Command::SessionGet { id } | Command::Attach { id } => (id.as_str(), ""),
            Command::Send { session, .. }
            | Command::Interrupt { session }
            | Command::Resume { session }
            | Command::Resend { session, .. }
            | Command::SetMode { session, .. }
            | Command::SetModel { session, .. }
            | Command::SetDir { session, .. }
            | Command::Compact { session } => (session.as_str(), ""),
            Command::GoalAction { id, .. } => ("", id.as_str()),
            _ => ("", ""),
        };
        tracing::debug!(session, goal, command = name.split([' ', '{', '(']).next().unwrap_or(""), "request from a client");
    }
    match cmd {
        Command::Ping => Ok(json!({ "version": crate::VERSION, "pid": std::process::id() })),
        Command::Status => {
            let cfg = engine.cfg();
            Ok(json!({
                "version": crate::VERSION,
                "pid": std::process::id(),
                "uptime_secs": started.elapsed().as_secs(),
                "model": cfg.model.default,
                "running": engine.running_sessions(),
                "goals": store.goal_list(false)?,
                "doing": store.spans_open()?,
                "phones": phones_here(engine),
            }))
        }
        Command::Shutdown => {
            shutdown.cancel();
            Ok(Value::Null)
        }
        Command::Reload => {
            engine.reload_config()?;
            Ok(json!({ "model": engine.cfg().model.default }))
        }
        Command::McpServers => Ok(json!(crate::mcp::servers(&engine.paths, &engine.cfg()))),
        Command::Activity { span_ms, buckets } => {
            let buckets = buckets.clamp(1, 500);
            let bucket_ms = (span_ms / buckets as i64).max(100);
            let now = crate::telemetry::now_ms();
            // A call that began a little before the window still counts for the time it ran into it.
            let calls = store.activity_since(now - bucket_ms * buckets as i64 - 3_600_000)?;
            Ok(json!(crate::activity::bucket(&calls, now, bucket_ms, buckets)))
        }
        Command::McpAction { name, action } => {
            let Some(server) = engine.cfg().mcp.servers.get(&name).cloned() else {
                bail!("no MCP server `{name}` is configured");
            };
            if matches!(action.as_str(), "enable" | "disable" | "remove") {
                crate::pack::owned(&server, &name)?;
            }
            match action.as_str() {
                "enable" | "disable" => engine.update_config(|cfg| {
                    if let Some(s) = cfg.mcp.servers.get_mut(&name) {
                        s.enabled = action == "enable";
                    }
                    Ok(())
                })?,
                "remove" => {
                    crate::mcp::cancel_login(&name);
                    engine.update_config(|cfg| {
                        cfg.mcp.servers.remove(&name);
                        Ok(())
                    })?;
                    crate::mcp::oauth::remove(&engine.paths, &name)?;
                }
                "refresh" => {
                    if !engine.cfg().mcp.servers[&name].enabled {
                        bail!("`{name}` is disabled");
                    }
                    crate::mcp::refresh_in_background(&engine.paths, engine.cfg(), &name);
                }
                "login" => crate::mcp::begin_login(&engine.paths, engine.cfg(), &name)?,
                "logout" => {
                    crate::mcp::logout(&engine.paths, &name).await?;
                }
                other => bail!("unknown MCP action {other:?} (expected enable, disable, refresh, login, logout or remove)"),
            }
            Ok(json!(crate::mcp::servers(&engine.paths, &engine.cfg())))
        }
        Command::McpAdd { name, server } => {
            if engine.cfg().mcp.servers.contains_key(&name) {
                bail!("there is already an MCP server `{name}`");
            }
            crate::mcp::validate(&name, &server)?;
            engine.update_config(|cfg| {
                cfg.mcp.servers.insert(name.clone(), server);
                Ok(())
            })?;
            Ok(json!(crate::mcp::servers(&engine.paths, &engine.cfg())))
        }
        Command::Shell { session, place, command, id, auth_sock } => user_shell(engine, session, place, command, id, auth_sock).await,
        Command::ShellStop { id } => Ok(json!({ "stopped": crate::tools::shell::stop_by_user(&id) })),
        Command::McpCall { server, tool, input } => mcp_call(engine, server, tool, input, CancellationToken::new()).await,
        Command::SessionCreate { cwd, title, model } => {
            let session = engine.create_chat_session(&cwd, title, model)?;
            Ok(json!({ "session": session }))
        }
        Command::SessionGet { id } => {
            let id = store.resolve_session(&id)?;
            session_shown(engine, &id, store.messages_from(&id, 0)?)
        }
        Command::SessionRead { id, after, before, limit } => {
            let id = store.resolve_session(&id)?;
            let (messages, more) = store.messages_between(&id, after, before, limit)?;
            let mut shown = session_shown(engine, &id, messages)?;
            shown["more"] = json!(more);
            Ok(shown)
        }
        Command::SessionList { limit } => {
            let limit = if limit > 0 { limit.min(1000) } else { 200 };
            let asked = engine.all_approvals();
            let rows = store.list_sessions(false, limit)?.into_iter().map(|s| SessionRow {
                // By the engine and not the record: a session is at work when something is working on it.
                running: engine.is_running(&s.id),
                asking: asked.iter().filter(|(root, _)| *root == s.id).count(),
                id: s.id,
                title: s.title,
                cwd: s.cwd,
                kind: s.kind,
                goal_id: s.goal_id,
                model: s.model,
                mode: s.perm_mode,
                updated_at: s.updated_at,
            });
            Ok(json!(rows.collect::<Vec<_>>()))
        }
        Command::SessionSearch { query } => {
            let words: Vec<String> = query.split_whitespace().map(String::from).collect();
            let found = store.sessions_saying(&words, 30)?;
            Ok(json!(found.into_iter().map(|(s, message, said)| json!({ "session": s, "message": message, "said": said })).collect::<Vec<_>>()))
        }
        Command::SessionRename { id, title } => {
            let id = store.resolve_session(&id)?;
            let title = crate::util::first_line(title.trim(), 200);
            if title.is_empty() {
                bail!("a session needs a name");
            }
            store.set_title(&id, &title)?;
            engine.emit(&store.require_session(&id)?, Event::SessionChanged);
            Ok(Value::Null)
        }
        Command::SessionDelete { id } => {
            let id = store.resolve_session(&id)?;
            let session = store.require_session(&id)?;
            let mut family = vec![id.clone()];
            let mut at = 0;
            while at < family.len() {
                family.extend(store.children(&family[at])?.into_iter().map(|c| c.id));
                at += 1;
            }
            if family.iter().any(|id| engine.is_running(id)) {
                bail!("that session is at work: stop it first, then delete it");
            }
            // A goal still to be worked on would only begin again in a new session.
            if let Some(goal) = session.goal_id.as_ref().and_then(|g| store.goal_get(g).ok().flatten())
                && !matches!(goal.status.as_str(), "completed" | "cancelled")
            {
                engine.set_goal_status(&goal.id, "cancelled", "cancelled by the user")?;
            }
            store.delete_session(&id)?;
            Ok(Value::Null)
        }
        Command::Approvals => {
            let asked = engine.all_approvals().into_iter().map(|(root, approval)| {
                let s = store.require_session(&root)?;
                Ok(Asked { root, title: s.title, cwd: s.cwd, approval })
            });
            Ok(json!(asked.collect::<Result<Vec<_>>>()?))
        }
        Command::PhoneStatus => phone_status(engine).await,
        Command::PhoneTurn { on } => {
            engine.update_config(|cfg| {
                cfg.phone.enabled = on;
                Ok(())
            })?;
            engine.phone.poke();
            // Answered once it is so, or once it is known that it cannot be.
            for _ in 0..40 {
                let now = phone_status(engine).await?;
                if now["listening"] == json!(on) || now["trouble"] != json!("") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            phone_status(engine).await
        }
        Command::PhonePair => {
            let now = phone_status(engine).await?;
            if now["listening"] != json!(true) {
                bail!("the phone gateway is not on: `narsil phone on`");
            }
            Ok(json!({ "code": engine.phone.code()?, "port": now["port"] }))
        }
        Command::PhoneForget { phone } => Ok(json!({ "name": engine.phone.forget(&engine.paths, &phone)?.name })),
        Command::Attach { id } => {
            let id = store.resolve_session(&id)?;
            let session = store.require_session(&id)?;
            *attached.lock().unwrap_or_else(|e| e.into_inner()) = Some(session.root_id.clone());
            Ok(json!({ "root": session.root_id }))
        }
        Command::Send { session, text, images, pictures } => {
            if text.trim().is_empty() && images.is_empty() && pictures.is_empty() {
                bail!("empty message");
            }
            let id = store.resolve_session(&session)?;
            // Read before anything is queued: a message is not sent with an image missing.
            let mut images = crate::attach::load_all(&images)?;
            images.extend(crate::attach::sent(&pictures)?);
            engine.send_user_message(&id, &text, &images)?;
            Ok(Value::Null)
        }
        Command::Interrupt { session } => {
            let id = store.resolve_session(&session)?;
            let s = store.require_session(&id)?;
            let mut paused_goal = false;
            if let Some(goal) = s.goal_id.as_ref().and_then(|g| store.goal_get(g).ok().flatten()) {
                if s.kind == "goal" && goal.status == "active" {
                    // Otherwise the supervisor would simply start the next turn.
                    engine.set_goal_status(&goal.id, "paused", "paused by the user")?;
                    paused_goal = true;
                }
            }
            let stopped = engine.interrupt(&id, false);
            Ok(json!({ "stopped": stopped, "paused_goal": paused_goal }))
        }
        Command::Resume { session } => {
            let id = store.resolve_session(&session)?;
            let s = store.require_session(&id)?;
            if let Some(goal) = s.goal_id.as_ref().and_then(|g| store.goal_get(g).ok().flatten()) {
                if s.kind == "goal" && matches!(goal.status.as_str(), "paused" | "blocked") {
                    engine.set_goal_status(&goal.id, "active", "resumed by the user")?;
                    return Ok(json!({ "resumed": "goal" }));
                }
            }
            if engine.is_running(&id) {
                bail!("the session is already running");
            }
            engine.start_run(&id);
            Ok(json!({ "resumed": "session" }))
        }
        Command::Resend { session, text } => {
            let id = store.resolve_session(&session)?;
            let said = engine.resend(&id, &text)?;
            Ok(json!({ "resent": said }))
        }
        Command::Approve { id, decision } => {
            let decision = match decision.as_str() {
                "allow" => Decision::Allow,
                "always" => Decision::Always,
                "deny" => Decision::Deny,
                other => bail!("unknown decision {other:?}"),
            };
            if !engine.resolve_approval(&id, decision) {
                bail!("that approval request is no longer pending");
            }
            Ok(Value::Null)
        }
        Command::SetMode { session, mode } => {
            if !matches!(mode.as_str(), "ask" | "auto") {
                bail!("mode must be ask or auto");
            }
            let id = store.resolve_session(&session)?;
            store.set_perm_mode(&id, &mode)?;
            engine.emit(&store.require_session(&id)?, Event::SessionChanged);
            Ok(Value::Null)
        }
        Command::SetModel { session, model } => {
            let id = store.resolve_session(&session)?;
            // Mid-turn, the change is taken up at the session's next step.
            let now = engine.switch_model(&id, model.trim())?;
            Ok(json!({ "deferred": !now }))
        }
        Command::WorkClear { cwd } => {
            let dropped = engine.clear_work(&cwd)?;
            Ok(json!({ "dropped": dropped }))
        }
        Command::SetDir { session, dir } => {
            let id = store.resolve_session(&session)?;
            if engine.is_running(&id) {
                bail!("the session is busy; change directory between turns");
            }
            let now = engine.change_directory(&id, &dir, false, true)?;
            engine.emit_work(&crate::context::project_dir(&now));
            Ok(json!({ "cwd": now }))
        }
        Command::SetPlace { session, place } => {
            let id = store.resolve_session(&session)?;
            if engine.is_running(&id) {
                bail!("the session is busy; move it between turns");
            }
            let now = engine.set_place(&id, &place)?;
            engine.emit_work(&crate::context::project_dir(&now));
            Ok(json!({ "cwd": now }))
        }
        Command::SshHosts => Ok(json!(crate::remote::hosts(&engine.cfg()))),
        Command::SshOpen { host, dir, auth_sock } => {
            crate::remote::set_agent(&engine.paths, &auth_sock);
            let (place, found) = crate::remote::open(&engine.cfg(), &engine.paths, &host, &dir).await?;
            Ok(json!({ "place": place, "host": found, "says": found.line() }))
        }
        Command::SshSave { name, host } => {
            crate::remote::validate(&name, &host)?;
            engine.update_config(|cfg| {
                cfg.ssh.hosts.insert(name.clone(), host);
                Ok(())
            })?;
            Ok(json!(crate::remote::hosts(&engine.cfg())))
        }
        Command::SshRemove { name } => {
            engine.update_config(|cfg| {
                if cfg.ssh.hosts.remove(&name).is_none() {
                    bail!("there is no host `{name}` in config.toml");
                }
                Ok(())
            })?;
            Ok(json!(crate::remote::hosts(&engine.cfg())))
        }
        Command::Models => {
            let cfg = engine.cfg();
            Ok(json!({
                "providers": engine.list_models().await,
                "default": cfg.model.default,
                "subagent": cfg.model.subagent,
            }))
        }
        Command::SetConfigModel { role, model } => {
            engine.set_config_model(&role, model.trim())?;
            Ok(Value::Null)
        }
        Command::Compact { session } => {
            let id = store.resolve_session(&session)?;
            if store.message_count(&id)? == 0 {
                bail!("nothing to compact yet");
            }
            engine.compact_now(&id).await?;
            Ok(Value::Null)
        }
        Command::GoalAdd { objective, cwd, model } => {
            if objective.trim().is_empty() {
                bail!("the goal needs an objective");
            }
            let model = engine.default_model(model)?;
            let goal = store.goal_create(objective.trim(), &cwd, &model)?;
            engine.emit_global(Event::Goal { goal: goal.clone() });
            // Create the session right away so a client can attach to it. That also puts
            // what memory already holds on the subject in front of it, before the first step.
            let sid = goals::ensure_session(&engine, &goal)?;
            let session = store.require_session(&sid)?;
            engine.write_goal_note(&goal.id);
            let goal = store.goal_get(&goal.id)?.ok_or_else(|| anyhow!("goal vanished"))?;
            Ok(json!({ "goal": goal, "session": session }))
        }
        Command::GoalAction { id, action } => {
            let id = store.resolve_goal(&id)?;
            let goal = store.goal_get(&id)?.ok_or_else(|| anyhow!("no such goal"))?;
            // `limit 30m`, `limit 2h`, `limit 5t` (turns from here), `limit none` (until stopped).
            if let Some(given) = action.strip_prefix("limit ") {
                let given = given.trim();
                let amount = |unit: char| given.strip_suffix(unit).and_then(|n| n.trim().parse::<f64>().ok()).filter(|n| *n > 0.0);
                let (until, turn) = match given {
                    "none" => (-1, 0),
                    _ => match (amount('m'), amount('h'), amount('t')) {
                        (Some(m), _, _) => (crate::util::now() + (m * 60.0) as i64, 0),
                        (_, Some(h), _) => (crate::util::now() + (h * 3600.0) as i64, 0),
                        (_, _, Some(t)) => (-1, goal.iterations + t as i64),
                        _ => bail!("a limit is written 30m, 2h, 5t (turns) or none, not {given:?}"),
                    },
                };
                store.goal_set_limits(&id, until, turn)?;
                if goal.status == "paused" {
                    engine.set_goal_status(&id, "active", "resumed by the user")?;
                } else if let Some(goal) = store.goal_get(&id)? {
                    engine.emit_global(Event::Goal { goal });
                }
                return Ok(json!({ "goal": store.goal_get(&id)? }));
            }
            let (status, note) = match action.as_str() {
                "pause" => ("paused", "paused by the user"),
                "resume" => ("active", "resumed by the user"),
                "cancel" => ("cancelled", "cancelled by the user"),
                other => bail!("unknown goal action {other:?}"),
            };
            if goal.status == status {
                bail!("goal {id} is already {status}");
            }
            if action == "pause" && goal.status != "active" {
                bail!("goal {id} is {}, not active", goal.status);
            }
            engine.set_goal_status(&id, status, note)?;
            if status != "active" {
                if let Some(sid) = &goal.session_id {
                    engine.interrupt(sid, true);
                }
            }
            Ok(json!({ "goal": store.goal_get(&id)? }))
        }
    }
}
