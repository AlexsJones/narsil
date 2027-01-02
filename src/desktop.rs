//! The desktop window: narsil as an application of its own (`narsil ui`),
//! beside the TUI and for the same sessions. It is a client of the daemon as
//! the TUI is, over the same socket, and it keeps the conversation the same
//! way (`crate::view`). This side holds everything that is not drawing: the
//! connection, the conversation as items, and what each item says. The web
//! view is sent rows ready to show and sends back what the user did.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::{Mutex, mpsc};

use crate::client::Conn;
use crate::config::Paths;
use crate::proto::{ApprovalInfo, Command, Envelope, Event};
use crate::store::{Session, Store};
use crate::types::StoredMessage;
use crate::util::{first_line, fmt_tokens};
use crate::view::{self, Item, Transcript};

pub mod install;
mod native;
mod packs;
mod sheets;
mod welcome;

/// What `narsil ui` was asked to open.
pub struct Open {
    pub cwd: String,
    /// A session to open at once (an id or a unique prefix).
    pub session: Option<String>,
    /// Open the latest session of this directory.
    pub cont: bool,
}

/// The most of a tool's output a row carries: the rest is a keypress away in the TUI
/// and will be a click away here.
const OUTPUT_SHOWN: usize = 20_000;

struct Entry {
    key: u64,
    item: Item,
    /// Changed since it was last sent to the window.
    fresh: bool,
    /// The message it was made from, once there is one: a `!` command has none
    /// until the daemon has put it in the conversation for the agent to see.
    msg: i64,
}

/// The conversation in the window.
#[derive(Default)]
struct Talk {
    session: Option<Session>,
    entries: Vec<Entry>,
    next_key: u64,
    last_msg_id: i64,
    /// The reply as it has come so far, and the reasoning before it.
    stream: String,
    thinking: String,
    run_state: String,
    approvals: Vec<ApprovalInfo>,
    context_tokens: i64,
    /// The `!` commands still running.
    shells: Vec<String>,
    /// The session being opened in this one's place, and whether something it said
    /// came while it was: that was not taken in, and the session is read again.
    arriving: Option<String>,
    missed: bool,
}

impl Transcript for Talk {
    fn push(&mut self, item: Item) {
        self.next_key += 1;
        self.entries.push(Entry { key: self.next_key, item, fresh: true, msg: 0 });
    }

    fn with_tool(&mut self, id: &str, change: &mut dyn FnMut(&mut Item)) -> bool {
        let Some(e) = self.entries.iter_mut().rev().find(|e| matches!(&e.item, Item::Tool { id: i, .. } if i == id)) else { return false };
        change(&mut e.item);
        e.fresh = true;
        true
    }

    fn claim_shell(&mut self, command: &str, msg: i64) -> bool {
        // The command was run from here and is on the page already: the message is that same command.
        let Some(e) = self.entries.iter_mut().rev().find(|e| e.msg == 0 && matches!(&e.item, Item::Shell { command: c, .. } if c == command)) else { return false };
        e.msg = msg;
        true
    }
}

impl Talk {
    fn message(&mut self, m: &StoredMessage) {
        self.last_msg_id = self.last_msg_id.max(m.id);
        let before = self.entries.len();
        view::fold_message(self, m);
        // What is on the page and not yet of a message is of this one: the rows it made,
        // and a tool call that was shown starting before the message that asked for it
        // arrived. A `!` command run from here is left: it is claimed by the message that is it.
        for (at, e) in self.entries.iter_mut().enumerate().filter(|(_, e)| e.msg == 0) {
            if at >= before || !matches!(e.item, Item::Shell { .. }) {
                e.msg = m.id;
            }
        }
    }

    /// The row of the page that message `id` is at: the first made from it, or
    /// failing that the first made after it.
    fn row_of(&self, id: i64) -> Option<u64> {
        self.entries.iter().find(|e| e.msg >= id).map(|e| e.key)
    }

    /// Take in something the daemon pushed. False if it was not for this conversation.
    fn event(&mut self, env: Envelope) -> bool {
        // Passing words of a reply are made good by the message they end in; the rest is not.
        if self.arriving.as_ref().is_some_and(|arriving| *arriving == env.session || matches!(env.event, Event::Approval { .. } | Event::ApprovalDone { .. }))
            && !matches!(env.event, Event::TextDelta { .. } | Event::ThinkingDelta { .. })
        {
            self.missed = true;
        }
        let Some(session) = &self.session else { return false };
        if env.root != session.root_id {
            return false;
        }
        // Whoever in the tree asks, the user is the one to answer.
        match &env.event {
            Event::Approval { id, tool, summary, asked_by } => {
                self.approvals.retain(|a| a.id != *id);
                self.approvals.push(ApprovalInfo {
                    id: id.clone(),
                    session: env.session.clone(),
                    agent: env.agent.clone(),
                    tool: tool.clone(),
                    summary: summary.clone(),
                    asked_by: asked_by.clone(),
                });
                return true;
            }
            Event::ApprovalDone { id } => {
                self.approvals.retain(|a| a.id != *id);
                return true;
            }
            _ => {}
        }
        if env.session != session.id {
            return false;
        }
        match env.event {
            Event::TextDelta { text } => self.stream.push_str(&text),
            Event::ThinkingDelta { text } => self.thinking.push_str(&text),
            Event::StreamReset => {
                self.stream.clear();
                self.thinking.clear();
            }
            Event::Message { msg } => {
                if msg.role == crate::types::Role::Assistant {
                    self.stream.clear();
                    self.thinking.clear();
                }
                if msg.id > self.last_msg_id {
                    self.message(&msg);
                }
            }
            Event::ToolStart { id, name, input } => view::fold_tool_start(self, &id, &name, &input),
            Event::ToolEnd { id, is_error, output } => view::fold_tool_end(self, &id, is_error, output),
            Event::RunState { state } => {
                if state != "running" {
                    self.stream.clear();
                    self.thinking.clear();
                    for e in &mut self.entries {
                        if let Item::Tool { running: running @ true, .. } = &mut e.item {
                            *running = false;
                            e.fresh = true;
                        }
                    }
                }
                self.run_state = state;
            }
            Event::Usage { context_tokens, .. } => self.context_tokens = context_tokens,
            Event::Notice { level, text } => {
                let item = if level == "error" { Item::Error { text } } else { Item::Note { text } };
                self.push(item);
            }
            _ => return false,
        }
        true
    }

    /// What the window is to be told: the rows that changed (all of them when
    /// `whole`), and everything around the conversation as it now stands.
    fn patch(&mut self, whole: bool) -> Value {
        let cwd = self.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_default();
        let rows: Vec<Value> = self.entries.iter_mut().filter(|e| whole || e.fresh).map(|e| {
            e.fresh = false;
            row(e, &cwd)
        }).collect();
        json!({
            "whole": whole,
            // Patches are numbered as they are made. One can reach the window by two roads
            // (the answer to what it asked, and news pushed to it), and the window must be
            // able to tell when the older has arrived after the newer.
            "seq": PATCHES.fetch_add(1, Ordering::SeqCst) + 1,
            "rows": rows,
            "stream": if self.stream.trim().is_empty() { Value::Null } else { json!(markdown(&self.stream)) },
            "thinking": first_line(self.thinking.trim(), 200),
            "run_state": if self.shells.is_empty() { self.run_state.as_str() } else { "running" },
            "approvals": self.approvals,
            "session": self.session.as_ref().map(session_row),
            "context": if self.context_tokens > 0 { fmt_tokens(self.context_tokens) } else { String::new() },
        })
    }
}

static PATCHES: AtomicU64 = AtomicU64::new(0);

/// An item as the window shows it. Everything said here is text or HTML this
/// side made: the window puts it on screen and decides nothing.
fn row(e: &Entry, cwd: &str) -> Value {
    let (kind, body) = match &e.item {
        Item::User { text } => ("user", json!({ "text": text, "images": crate::attach::marked(text) })),
        Item::Assistant { text } => ("assistant", json!({ "html": markdown(text), "text": text })),
        Item::Thinking { text } => ("thinking", json!({ "text": text })),
        Item::Note { text } => ("note", json!({ "text": text })),
        Item::Error { text } => ("error", json!({ "text": text })),
        Item::Receipt { text, .. } => ("receipt", json!({ "text": text })),
        Item::Divider { text } => ("divider", json!({ "text": text })),
        Item::Shell { command, host, output, is_error, .. } => (
            "tool",
            json!({
                "name": "!",
                "summary": match host { Some(h) => format!("{command}  @{h}"), None => command.clone() },
                "output": output.as_deref().map(shown),
                "is_error": is_error,
                "running": output.is_none(),
            }),
        ),
        Item::Tool { name, input, output, is_error, running, agents, .. } => (
            "tool",
            json!({
                "name": name,
                "summary": crate::tools::describe_call_at(cwd, name, input),
                "output": output.as_deref().map(shown),
                "is_error": is_error,
                "running": running,
                "agents": agents.iter().map(|a| json!({ "name": a.name, "state": a.state, "task": first_line(&a.task, 120) })).collect::<Vec<_>>(),
            }),
        ),
    };
    json!({ "key": e.key, "kind": kind, "body": body })
}

/// A tool's output as it is shown: secrets kept out, and not without end.
fn shown(output: &str) -> String {
    let kept = crate::secrets::kept(output);
    let kept = kept.trim_end();
    if kept.len() <= OUTPUT_SHOWN {
        return kept.to_string();
    }
    let mut cut = OUTPUT_SHOWN;
    while !kept.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n… {} more characters", &kept[..cut], kept.len() - cut)
}

/// A reply as HTML. What the model wrote is text and stays text: any HTML in
/// it is shown as it was typed and never becomes part of the page.
fn markdown(text: &str) -> String {
    use pulldown_cmark::{Event as Md, Options, Parser, html};
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(text, options).map(|event| match event {
        Md::Html(raw) | Md::InlineHtml(raw) => Md::Text(raw),
        other => other,
    });
    let mut out = String::with_capacity(text.len() * 3 / 2);
    html::push_html(&mut out, parser);
    out
}

/// A session as the sidebar lists it.
/// The items that are `own`, with the ones they are under and the ones under them: a
/// session's work is shown in the trees it belongs to.
fn related(work: &[crate::work::Item], own: &dyn Fn(&crate::work::Item) -> bool) -> std::collections::HashSet<String> {
    let parent_of: std::collections::HashMap<&str, &str> = work.iter().filter_map(|i| Some((i.id.as_str(), i.parent.as_deref()?))).collect();
    let owned: std::collections::HashSet<&str> = work.iter().filter(|i| own(i)).map(|i| i.id.as_str()).collect();
    let mut shown = std::collections::HashSet::new();
    for item in work {
        // From the item up to its root: the way up from one that is own, or the way down to one.
        let mut line = vec![item.id.as_str()];
        while let Some(parent) = parent_of.get(line[line.len() - 1]).filter(|p| !line.contains(p)) {
            line.push(parent);
        }
        if let Some(at) = line.iter().position(|id| owned.contains(id)) {
            // Under something own (or own itself): it, and everything between.
            shown.extend(line[..=at].iter().map(|id| id.to_string()));
            // And what an own item is under, for where it stands.
            if at == 0 {
                shown.extend(line.iter().map(|id| id.to_string()));
            }
        }
    }
    shown
}

fn session_row(s: &Session) -> Value {
    let home = std::env::var("HOME").unwrap_or_default();
    let place = match s.cwd.strip_prefix(&home).filter(|_| !home.is_empty()) {
        Some(rest) => format!("~{rest}"),
        None => s.cwd.clone(),
    };
    json!({
        "id": s.id,
        "title": if s.title.trim().is_empty() { "New session".to_string() } else { first_line(&s.title, 80) },
        "place": place,
        "folder": s.cwd.trim_end_matches('/').rsplit('/').next().unwrap_or(""),
        "model": s.model,
        "mode": s.perm_mode,
        "running": s.run_state == "running",
        "age": crate::util::fmt_age(s.updated_at),
    })
}

struct Desk {
    paths: Paths,
    open: Open,
    store: Store,
    conn: Arc<Mutex<Option<Arc<Conn>>>>,
    /// Held while a session is being opened: one is opened at a time.
    opening: Mutex<()>,
    /// The daemon is being restarted from here: its going is no news.
    restarting: Arc<AtomicBool>,
    /// Counts the `!` commands, to tell them apart.
    shells: AtomicU64,
    talk: Arc<Mutex<Talk>>,
    /// Chosen with no session open: what the next one starts with.
    pending_model: Mutex<Option<String>>,
    pending_mode: Mutex<Option<String>>,
    /// Where the next session starts, when it is not where the window was opened: a host `/ssh` reached.
    place: Mutex<Option<String>>,
    /// What `/voice` is recording, while it is.
    recorder: Mutex<Option<crate::voice::Recorder>>,
    /// What is being done to the packs, or was last: see `packs`.
    packs: Arc<packs::Packs>,
    /// The cluster as `/kubenodes` last read it: what a node or a pod opened from it is drawn from.
    #[cfg(feature = "k8s")]
    cluster: Mutex<Option<crate::tui::k8sview::Cluster>>,
}

impl Desk {
    /// The connection to the daemon, made (and the daemon started) at the first need of it.
    async fn conn(&self, app: &AppHandle) -> Result<Arc<Conn>> {
        let mut held = self.conn.lock().await;
        if let Some(conn) = held.as_ref() {
            return Ok(conn.clone());
        }
        let mut conn = Conn::connect_or_start(&self.paths).await?;
        let events = conn.take_events();
        let conn = Arc::new(conn);
        tauri::async_runtime::spawn(follow(app.clone(), self.talk.clone(), self.store.clone(), events, self.restarting.clone(), self.conn.clone(), Arc::downgrade(&conn)));
        *held = Some(conn.clone());
        Ok(conn)
    }

    /// Run narsil itself to do something that ends the daemon the window is talking to
    /// (`restart`, `update`), and take up with the next one where the window was.
    /// What it printed.
    async fn renew(&self, app: &AppHandle, what: &str) -> Result<String> {
        self.restarting.store(true, Ordering::SeqCst);
        let mut run = std::process::Command::new(crate::service::program());
        run.arg(what);
        // For trying the window out: what to run in place of narsil's own update. Not in a release build.
        if let Some(instead) = std::env::var("NARSIL_UI_UPDATE_CMD").ok().filter(|_| cfg!(debug_assertions) && what == "update") {
            run = std::process::Command::new("sh");
            run.args(["-c", &instead]);
        }
        let ran = tauri::async_runtime::spawn_blocking(move || run.stdin(std::process::Stdio::null()).output()).await;
        // Whatever happened, the old connection is gone: connect afresh (which starts a daemon if none is up).
        *self.conn.lock().await = None;
        let conn = self.conn(app).await;
        self.restarting.store(false, Ordering::SeqCst);
        conn?;
        let printed = match ran {
            Ok(Ok(out)) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
            Ok(Ok(out)) => anyhow::bail!("{}", first_line(String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("it did not say why"), 300)),
            Ok(Err(e)) => anyhow::bail!("could not run narsil {what}: {e}"),
            Err(e) => anyhow::bail!("{e}"),
        };
        let open = self.talk.lock().await.session.as_ref().map(|s| s.id.clone());
        if let Some(id) = open {
            let _ = app.emit("narsil:patch", self.show(app, &id).await?);
        }
        Ok(printed)
    }

    /// Stop the daemon and start it again, as `narsil restart` does. What the new
    /// daemon says its version is.
    async fn restart(&self, app: &AppHandle) -> Result<String> {
        self.renew(app, "restart").await?;
        let status = self.conn(app).await?.call(Command::Status).await.ok();
        Ok(status.as_ref().and_then(|s| s["version"].as_str()).unwrap_or("?").to_string())
    }

    /// Where a `!` command runs and a new session starts: the session's directory, or the window's.
    async fn here(&self) -> String {
        if let Some(s) = &self.talk.lock().await.session {
            return s.cwd.clone();
        }
        self.place.lock().await.clone().unwrap_or_else(|| self.open.cwd.clone())
    }

    /// Whether what is typed is a shell command of the user's own: it starts with `!`.
    /// A scripted model is told what to do in the same way (`!bash`, `!say`), and keeps those.
    async fn is_shell(&self, text: &str) -> bool {
        let Some(rest) = text.strip_prefix('!') else { return false };
        if text.contains('\n') {
            return false;
        }
        let cfg = crate::config::Config::load(&self.paths).ok();
        let model = match &self.talk.lock().await.session {
            Some(s) => s.model.clone(),
            None => cfg.as_ref().map(|c| c.model.default.clone()).unwrap_or_default(),
        };
        let scripted = cfg.is_some_and(|c| c.providers.get(model.split('/').next().unwrap_or("")).is_some_and(|p| p.kind == "mock"));
        let word = rest.split_whitespace().next().unwrap_or("");
        !(scripted && matches!(word, "bash" | "tool" | "tools" | "say" | "after" | "images"))
    }

    /// Run a command of the user's own where the session is: on this machine, or on its
    /// host. It is on the page at once, and its output joins it when the daemon has it.
    async fn shell(&self, app: &AppHandle, command: &str) -> Result<Value> {
        if command.is_empty() {
            anyhow::bail!("! runs a shell command: ! ls");
        }
        let conn = self.conn(app).await?;
        let id = format!("{}-{}", std::process::id(), self.shells.fetch_add(1, Ordering::SeqCst) + 1);
        let place = self.here().await;
        let host = crate::remote::split(&place).map(|(host, _)| host.to_string());
        let mut talk = self.talk.lock().await;
        talk.push(Item::Shell { id: id.clone(), command: command.to_string(), host, output: None, is_error: false, seen: true });
        talk.shells.push(id.clone());
        let cmd = Command::Shell {
            session: talk.session.as_ref().map(|s| s.id.clone()),
            place,
            command: command.to_string(),
            id: id.clone(),
            auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default(),
        };
        let (app, shared) = (app.clone(), self.talk.clone());
        tauri::async_runtime::spawn(async move {
            let result = conn.call(cmd).await;
            let mut talk = shared.lock().await;
            talk.shells.retain(|s| *s != id);
            let (said, failed, noted) = match result {
                Ok(v) => (v["output"].as_str().unwrap_or("").to_string(), v["is_error"] == true, v["noted"] == true),
                Err(e) => (format!("{e:#}"), true, false),
            };
            let in_session = talk.session.is_some();
            if let Some(e) = talk.entries.iter_mut().rev().find(|e| matches!(&e.item, Item::Shell { id: i, .. } if *i == id)) {
                if let Item::Shell { output, is_error, seen, .. } = &mut e.item {
                    *output = Some(said);
                    *is_error = failed;
                    *seen = noted || !in_session;
                }
                e.fresh = true;
            }
            let _ = app.emit("narsil:patch", talk.patch(false));
        });
        Ok(talk.patch(false))
    }

    /// What the side panel shows: the goal this session works on, the work of its
    /// directory, and the subagents it has spawned.
    /// What the side panel shows. The work is this session's own, with its subagents':
    /// what they planned or did something to, in the trees it belongs to. `all` is the
    /// whole of the directory's instead, other sessions' with it.
    async fn panel(&self, all: bool) -> Result<Value> {
        let talk = self.talk.lock().await;
        let session = talk.session.clone();
        let cwd = session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| self.open.cwd.clone());
        let project = crate::context::project_dir(&cwd);
        let goal = match session.as_ref().and_then(|s| s.goal_id.clone()) {
            Some(id) => self.store.goal_get(&id)?,
            None => None,
        };
        let work = crate::work::load(&self.store, Some(&project)).unwrap_or_default();
        let agents = match &session {
            Some(s) => at_work(&self.store, self.store.subagents(&s.root_id).unwrap_or_default()),
            None => Vec::new(),
        };
        // Where in this conversation each item was last touched, and for the ones it
        // never touched, the session that did: a click goes to the one or opens the other.
        let anchors = session.as_ref().and_then(|s| crate::work::anchors(&self.store, &s.id).ok()).unwrap_or_default();
        let owners = crate::work::last_sessions(&self.store, &project).unwrap_or_default();
        let here = session.as_ref().map(|s| s.id.as_str()).unwrap_or("");
        let family: Vec<String> = match &session {
            Some(s) => [s.id.clone(), s.root_id.clone()].into_iter().chain(agents.iter().map(|a| a.id.clone())).collect(),
            None => Vec::new(),
        };
        let touched = crate::work::touched_by(&self.store, &family).unwrap_or_default();
        let of_this_session = related(&work, &|i: &crate::work::Item| touched.contains(&i.id) || family.contains(&i.claimed_by));
        let listed = |i: &&crate::work::Item| i.status != "removed" && (all || of_this_session.contains(&i.id));
        let elsewhere = work.iter().filter(|i| i.status != "removed" && !of_this_session.contains(&i.id)).count();
        // The item of the plan a subagent took, which says what it is for in fewer words than
        // its task: the item itself before the tree it is in, which the last to finish also closes.
        let work_of = |agent: &str| {
            let its = |i: &&crate::work::Item| i.claimed_by == agent || owners.get(&i.id).is_some_and(|owner| owner == agent);
            work.iter().filter(|i| i.parent.is_some()).find(its).or_else(|| work.iter().find(its))
        };
        Ok(json!({
            "goal": goal.map(|g| json!({
                "id": g.id,
                "objective": first_line(&g.objective, 240),
                "status": g.status,
                "note": first_line(&g.note, 240),
                "turns": g.iterations,
            })),
            "scope": if all { "here" } else { "session" },
            "elsewhere": elsewhere,
            "work": work.iter().filter(listed).map(|i| {
                let mut detail = Vec::new();
                if !i.body.trim().is_empty() {
                    detail.push(first_line(&i.body, 300));
                }
                if !i.result.trim().is_empty() {
                    detail.push(format!("Result: {}", first_line(&i.result, 300)));
                }
                json!({
                    "id": i.id,
                    "title": first_line(&i.title, 160),
                    "status": i.status,
                    "kind": i.kind,
                    "parent": i.parent,
                    "agent": i.claimed_agent,
                    "closed": i.closed(),
                    "detail": detail.join("\n"),
                    "at": anchors.get(&i.id).and_then(|msg| talk.row_of(*msg)),
                    "owner": owners.get(&i.id).filter(|owner| owner.as_str() != here && !anchors.contains_key(&i.id)),
                })
            }).collect::<Vec<_>>(),
            "agents": agents.iter().map(|a| json!({
                "id": a.id,
                "name": a.name,
                "task": first_line(&a.task, 160),
                "state": a.state,
                "activity": first_line(&a.activity, 120),
                "calls": a.calls,
                "tokens": fmt_tokens(a.tokens),
                "work": work_of(&a.id).map(|i| first_line(&i.title, 160)),
            })).collect::<Vec<_>>(),
            "parent": session.as_ref().and_then(|s| s.parent_id.clone()),
        }))
    }

    /// The notes of the Obsidian vault, for the pane under the sessions: whether
    /// one is set and can be reached, and each note by its path in the vault.
    async fn vault_notes(&self) -> Result<Value> {
        let cfg = crate::config::Config::load(&self.paths)?;
        let set = cfg.obsidian.vault.trim().to_string();
        if set.is_empty() {
            return Ok(json!({ "set": false }));
        }
        let root = crate::util::expand_tilde(&set);
        let (folder, exclude) = (cfg.obsidian.folder.clone(), cfg.obsidian.exclude.clone());
        let at = root.clone();
        // A vault on a drive that does not answer is waited for off the thread that draws.
        let notes = tauri::async_runtime::spawn_blocking(move || crate::obsidian::Vault::present(&at).then(|| crate::obsidian::Vault::at(at, &folder, &exclude).notes())).await?;
        Ok(match notes {
            None => json!({ "set": true, "there": false, "root": set }),
            Some(notes) => json!({
                "set": true,
                "there": true,
                "root": set,
                "at": root,
                "notes": notes.iter().map(|rel| crate::obsidian::rel_string(rel)).collect::<Vec<_>>(),
            }),
        })
    }

    /// The notes that have the words of `query` in them, best first, each with
    /// the lines the words were found on.
    async fn vault_find(&self, query: String) -> Result<Value> {
        let cfg = crate::config::Config::load(&self.paths)?;
        let found = tauri::async_runtime::spawn_blocking(move || {
            let Some(vault) = crate::obsidian::Vault::open(&cfg) else { return Vec::new() };
            vault.search(&query, 30).into_iter().map(|hit| json!({ "path": hit.path, "lines": hit.lines.iter().map(|(n, line)| json!({ "n": n, "text": crate::secrets::kept(line) })).collect::<Vec<_>>() })).collect()
        })
        .await?;
        Ok(json!(found))
    }

    fn sessions(&self) -> Result<Vec<Value>> {
        Ok(self.store.list_sessions(false, 200)?.iter().map(session_row).collect())
    }

    /// The sessions in which the words of `query` were said, each with the words
    /// round where they were last said and the message that said them.
    fn sessions_find(&self, query: &str) -> Result<Vec<Value>> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let found = self.store.sessions_saying(&words, 30)?;
        Ok(found
            .iter()
            .map(|(session, message, text)| {
                let mut row = session_row(session);
                row["said"] = json!(crate::secrets::kept(&crate::util::round_the_word(text, words.first().map(String::as_str).unwrap_or(""), 90)));
                row["message"] = json!(message);
                row
            })
            .collect())
    }

    /// Show a session in the window and follow it.
    async fn show(&self, app: &AppHandle, id: &str) -> Result<Value> {
        // One at a time: the session the daemon was last told to follow is then the one shown.
        let _one = self.opening.lock().await;
        let conn = self.conn(app).await?;
        // Subscribe first, then read: an event in between is told apart by its message id.
        conn.call(Command::Attach { id: id.to_string() }).await?;
        let mut tries = 0;
        loop {
            {
                let mut talk = self.talk.lock().await;
                talk.arriving = Some(id.to_string());
                talk.missed = false;
            }
            let v = conn.call(Command::SessionGet { id: id.to_string() }).await?;
            let session: Session = serde_json::from_value(v["session"].clone())?;
            let messages: Vec<StoredMessage> = serde_json::from_value(v["messages"].clone())?;
            let mut fresh = Talk {
                run_state: if v["running"] == true { "running".into() } else { session.run_state.clone() },
                approvals: serde_json::from_value(v["approvals"].clone()).unwrap_or_default(),
                context_tokens: session.context_tokens,
                session: Some(session),
                ..Talk::default()
            };
            for m in &messages {
                fresh.message(m);
            }
            let mut talk = self.talk.lock().await;
            tries += 1;
            // Something it said came after it was read and before it could be shown (an ask for
            // leave, a tool's end): the window was not yet following it, so it is read again.
            if talk.missed && tries < 3 {
                continue;
            }
            *talk = fresh;
            retitle(app, talk.session.as_ref());
            return Ok(talk.patch(true));
        }
    }
}

/// Take in what the daemon pushes for as long as the connection lasts, and tell
/// the window. Everything already waiting is taken in before the window is told
/// once, so a reply that streams fast is drawn as fast as the window can, not
/// once a word.
async fn follow(
    app: AppHandle,
    talk: Arc<Mutex<Talk>>,
    store: Store,
    mut events: mpsc::UnboundedReceiver<Envelope>,
    restarting: Arc<AtomicBool>,
    held: Arc<Mutex<Option<Arc<Conn>>>>,
    this: std::sync::Weak<Conn>,
) {
    // What the side panel is made of: news of any of it, and the panel is read again.
    let side = |e: &Envelope| matches!(e.event, Event::Work { .. } | Event::Goal { .. } | Event::Agent { .. } | Event::SessionChanged | Event::RunState { .. });
    while let Some(first) = events.recv().await {
        let mut talk = talk.lock().await;
        let (was_running, asked) = (talk.run_state == "running", talk.approvals.len());
        // The session's own title, directory, model or mode changed: it is read again.
        let shown = talk.session.as_ref().map(|s| s.id.clone());
        let its_own = |e: &Envelope| matches!(e.event, Event::SessionChanged) && shown.as_deref() == Some(e.session.as_str());
        let mut beside = side(&first);
        let mut renamed = its_own(&first);
        let mut changed = talk.event(first);
        while let Ok(more) = events.try_recv() {
            beside |= side(&more);
            renamed |= its_own(&more);
            changed |= talk.event(more);
        }
        // (A session is given its title by the first thing said in it, of which nothing else tells.)
        let untitled = talk.session.as_ref().is_some_and(|s| s.title.is_empty());
        if let Some(now) = shown.filter(|_| renamed || untitled).and_then(|id| store.get_session(&id).ok().flatten()) {
            changed |= renamed || !now.title.is_empty();
            talk.session = Some(now);
            retitle(&app, talk.session.as_ref());
        }
        if beside {
            let _ = app.emit("narsil:panel", ());
        }
        if changed {
            let _ = app.emit("narsil:patch", talk.patch(false));
        }
        let title = talk.session.as_ref().map(|s| first_line(&s.title, 60)).unwrap_or_default();
        if talk.approvals.len() > asked {
            let ask = talk.approvals.last().map(|a| format!("Allow {}? {}", a.tool, first_line(&a.summary, 120))).unwrap_or_default();
            elsewhere(&app, &title, &ask);
        } else if was_running && talk.run_state != "running" {
            let last = talk.entries.iter().rev().find_map(|e| match &e.item {
                Item::Assistant { text } => Some(first_line(text, 140)),
                Item::Error { text } => Some(first_line(text, 140)),
                _ => None,
            });
            elsewhere(&app, &title, &last.unwrap_or_else(|| "It has stopped.".to_string()));
        }
    }
    // The connection is over. It is let go of, so that the next thing asked makes
    // another (starting a daemon if none is up) in place of waiting on this one;
    // unless another has been made already, which is not this one's to let go of.
    // One that was let go of on purpose (to restart or update) is no news.
    let was_the_one = {
        let mut held = held.lock().await;
        let it_is = held.as_ref().is_some_and(|now| this.upgrade().is_some_and(|this| Arc::ptr_eq(now, &this)));
        if it_is {
            *held = None;
        }
        it_is
    };
    if was_the_one && !restarting.load(Ordering::SeqCst) {
        let _ = app.emit("narsil:lost", "the daemon closed the connection");
    }
}

/// Something happened that the user would want to know of: if the window is not
/// the one in front, the system is asked to say so, and the window to ask for a look.
fn elsewhere(app: &AppHandle, title: &str, body: &str) {
    let Some(window) = app.get_webview_window("main") else { return };
    if window.is_focused().unwrap_or(true) {
        return;
    }
    let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    native::notify(if title.is_empty() { "narsil" } else { title }, &first_line(&native::plain(body), 240));
}

/// The window is called after the conversation in it, as a document's is after the document.
fn retitle(app: &AppHandle, session: Option<&Session>) {
    let Some(window) = app.get_webview_window("main") else { return };
    let title = match session.map(|s| first_line(&s.title, 70)).filter(|t| !t.trim().is_empty()) {
        Some(t) => format!("{t} · narsil"),
        None => "narsil".to_string(),
    };
    let _ = window.set_title(&title);
}

fn said(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// What the window starts with: where it is, the sessions there are, and the
/// conversation it was asked to open, if any.
#[tauri::command]
async fn boot(app: AppHandle, desk: State<'_, Desk>) -> Result<Value, String> {
    let wanted = match (&desk.open.session, desk.open.cont) {
        (Some(id), _) => Some(desk.store.resolve_session(id).map_err(said)?),
        (None, true) => desk.store.list_sessions(false, 200).map_err(said)?.into_iter().find(|s| s.cwd == desk.open.cwd).map(|s| s.id),
        (None, false) => None,
    };
    let talk = match wanted {
        Some(id) => Some(desk.show(&app, &id).await.map_err(said)?),
        None => None,
    };
    let start = json!({
        "version": crate::VERSION,
        "cwd": desk.open.cwd,
        "mac": cfg!(target_os = "macos"),
        "sessions": desk.sessions().map_err(said)?,
        "commands": sheets::offered(),
        "sections": sheets::sections(),
        "themes": native::themes(),
        "theme": native::theme_kept(&desk.paths),
        // For the documentation's screenshots, as NARSIL_MOCK_SCRIPT is for the TUI's: what
        // to type as the window opens, apart by `;;`. Not in a release build.
        "demo": if cfg!(debug_assertions) { std::env::var("NARSIL_UI_DEMO").ok() } else { None },
        // Whether to ask, unasked, if there is a newer release: not while being tried out.
        "checks": (!cfg!(debug_assertions) || std::env::var_os("NARSIL_UI_LATEST").is_some()) && std::env::var_os("NARSIL_UI_QUIET").is_none(),
        "talk": talk,
        // What to ask, when narsil is not set up; null when it is.
        "setup": welcome::questions(&desk, false).await.map_err(said)?,
    });
    witness("boot", &start);
    Ok(start)
}

#[tauri::command]
async fn sessions(desk: State<'_, Desk>) -> Result<Vec<Value>, String> {
    desk.sessions().map_err(said)
}

#[tauri::command]
async fn sessions_find(desk: State<'_, Desk>, query: String) -> Result<Vec<Value>, String> {
    desk.sessions_find(&query).map_err(said)
}

/// The row of the conversation shown that a message was made into.
#[tauri::command]
async fn row_of(desk: State<'_, Desk>, message: i64) -> Result<Option<u64>, String> {
    Ok(desk.talk.lock().await.row_of(message))
}

#[tauri::command]
async fn open_session(app: AppHandle, desk: State<'_, Desk>, id: String) -> Result<Value, String> {
    desk.show(&app, &id).await.map_err(said)
}

/// Say something to the session in the window, starting one here if there is none.
#[tauri::command]
async fn send(app: AppHandle, desk: State<'_, Desk>, text: String, images: Vec<String>) -> Result<Value, String> {
    if images.is_empty() && desk.is_shell(text.trim()).await {
        let shown = desk.shell(&app, text.trim()[1..].trim()).await.map_err(said)?;
        return Ok(json!({ "talk": shown }));
    }
    let text = native::with_marks(&text, &images);
    let images = crate::attach::marked(&text);
    let conn = desk.conn(&app).await.map_err(said)?;
    let current = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone());
    let (id, started) = match current {
        Some(id) => (id, None),
        None => {
            let model = desk.pending_model.lock().await.take();
            let made = conn.call(Command::SessionCreate { cwd: desk.here().await, title: None, model }).await.map_err(said)?;
            let id = made["session"]["id"].as_str().ok_or("the daemon did not say which session it made")?.to_string();
            if let Some(mode) = desk.pending_mode.lock().await.take() {
                conn.call(Command::SetMode { session: id.clone(), mode }).await.map_err(said)?;
            }
            let shown = desk.show(&app, &id).await.map_err(said)?;
            (id, Some(shown))
        }
    };
    conn.call(Command::Send { session: id, text, images, pictures: Vec::new() }).await.map_err(said)?;
    Ok(json!({ "talk": started }))
}

/// Ask again for a prompt in the open session. The text is the one under the
/// button; empty is the last prompt that never got a reply.
#[tauri::command]
async fn resend(app: AppHandle, desk: State<'_, Desk>, text: String) -> Result<Value, String> {
    let Some(id) = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone()) else {
        return Err("no session open yet".into());
    };
    let came = desk.conn(&app).await.map_err(said)?.call(Command::Resend { session: id, text }).await.map_err(said)?;
    Ok(json!({ "flash": came["resent"] }))
}

/// A slash command, or what a row of a sheet was clicked for.
#[tauri::command]
async fn command(app: AppHandle, desk: State<'_, Desk>, text: String) -> Result<Value, String> {
    let came = sheets::run(&desk, &app, &text).await.map_err(said);
    if let Ok(came) = &came {
        witness(&text, came);
    }
    came
}

/// With NARSIL_UI_WITNESS naming a file, a debug build writes there what it told
/// the window, a line each: how the interface is tried against what it is really sent.
fn witness(what: &str, told: &Value) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(file) = std::env::var_os("NARSIL_UI_WITNESS") else { return };
    if let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        use std::io::Write;
        let _ = writeln!(out, "{}", json!({ "what": what, "told": told }));
    }
}

/// Leave the session in the window for an empty one: the next thing said starts a session.
#[tauri::command]
async fn new_session(app: AppHandle, desk: State<'_, Desk>) -> Result<Value, String> {
    let mut talk = desk.talk.lock().await;
    *talk = Talk::default();
    retitle(&app, None);
    Ok(talk.patch(true))
}

#[tauri::command]
async fn interrupt(app: AppHandle, desk: State<'_, Desk>) -> Result<(), String> {
    // The `!` commands still running are stopped with the run.
    let shells = desk.talk.lock().await.shells.clone();
    for id in shells {
        let _ = desk.conn(&app).await.map_err(said)?.call(Command::ShellStop { id }).await;
    }
    let Some(id) = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone()) else { return Ok(()) };
    desk.conn(&app).await.map_err(said)?.call(Command::Interrupt { session: id }).await.map_err(said)?;
    Ok(())
}

#[tauri::command]
async fn approve(app: AppHandle, desk: State<'_, Desk>, id: String, decision: String) -> Result<(), String> {
    desk.conn(&app).await.map_err(said)?.call(Command::Approve { id, decision }).await.map_err(said)?;
    Ok(())
}

/// What the super bar says beside its commands just now, and which of them do not apply.
#[tauri::command]
async fn bar(app: AppHandle, desk: State<'_, Desk>, choices: Option<String>) -> Result<Value, String> {
    sheets::bar(&desk, &app, choices.as_deref()).await.map_err(said)
}

/// The directories that fit what has been typed after `/cd `, as the TUI completes them, and
/// whether what is typed is itself one to work in. On another machine there is nothing to
/// list from here: `away` says so.
#[tauri::command]
async fn directories(desk: State<'_, Desk>, typed: String) -> Result<Value, String> {
    let here = desk.here().await;
    if crate::remote::split(&here).is_some() {
        return Ok(json!({ "here": here, "away": true, "items": [], "is_dir": false }));
    }
    // Off the thread that draws: a folder on a drive that does not answer is waited for.
    let listed = tauri::async_runtime::spawn_blocking(move || {
        let base = std::path::Path::new(&here);
        let typed = typed.trim_start();
        let is_dir = !typed.is_empty() && crate::tools::resolve(&here, typed).is_dir();
        let mut items = crate::tui::complete::directories(typed, base);
        // Up and home are a pick away where nothing has been typed yet.
        if typed.is_empty() {
            if base.parent().is_some() {
                items.insert(0, "../".into());
            }
            items.push("~/".into());
        }
        json!({ "here": here, "away": false, "items": items, "is_dir": is_dir })
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(listed)
}

/// How the daemon stands, for the light at the foot of the sidebar: whether it
/// answers, which narsil it is and how long it has been up, and what there is to
/// say of one that is not this version (it goes on as it was until it is restarted).
#[tauri::command]
async fn daemon_state(app: AppHandle, desk: State<'_, Desk>) -> Result<Value, String> {
    let down = |word: String| json!({ "up": false, "ours": crate::VERSION, "word": word });
    let conn = match desk.conn(&app).await {
        Ok(conn) => conn,
        Err(e) => return Ok(down(said(e))),
    };
    // Not waited on for long: a daemon that does not say how it is is not up.
    let status = match tokio::time::timeout(std::time::Duration::from_secs(5), conn.call(Command::Status)).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => return Ok(down(said(e))),
        Err(_) => return Ok(down("the daemon is not answering".into())),
    };
    Ok(json!({
        "up": true,
        "ours": crate::VERSION,
        "version": status["version"],
        "uptime": status["uptime_secs"],
        "working": status["running"].as_array().map(|running| running.len()).unwrap_or(0),
        // The phones connected now, and the session each is in.
        "phones": status["phones"].as_array().cloned().unwrap_or_default(),
        "stale": crate::service::outdated(&status).map(|word| word.replace("(or /daemonrestart in the TUI) ", "").replace("Run `narsil restart`", "Restart it here")),
    }))
}

/// The latest release of narsil, and whether it is newer than this one.
#[tauri::command]
async fn update_check() -> Result<Value, String> {
    // For trying the window out: the release to take as the latest. Not in a release build.
    let latest = match std::env::var("NARSIL_UI_LATEST").ok().filter(|_| cfg!(debug_assertions)) {
        Some(said) => said,
        None => crate::update::latest_release().await.map_err(said)?,
    };
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let install = crate::update::detect(&exe.canonicalize().unwrap_or(exe));
    Ok(json!({
        "latest": latest,
        "ours": crate::VERSION,
        "newer": crate::update::newer(&latest, crate::VERSION),
        "how": install.how(),
        "checkout": install.of_a_checkout(),
    }))
}

/// Update narsil the way it was installed, as `narsil update` does, which also puts
/// the daemon on the new version. What it said, and the version there is now.
#[tauri::command]
async fn update_run(app: AppHandle, desk: State<'_, Desk>) -> Result<Value, String> {
    let printed = desk.renew(&app, "update").await.map_err(said)?;
    let now = tauri::async_runtime::spawn_blocking(|| std::process::Command::new(crate::service::program()).arg("--version").output()).await;
    let now = now.ok().and_then(|out| out.ok()).map(|out| String::from_utf8_lossy(&out.stdout).trim().trim_start_matches("narsil ").to_string()).unwrap_or_default();
    Ok(json!({
        "said": printed.lines().last().unwrap_or_default(),
        "version": now,
        "changed": !now.is_empty() && now != crate::VERSION,
    }))
}

/// Close this window and open narsil again, on the conversation it was showing:
/// after an update, the window is the old program until it is.
#[tauri::command]
async fn reopen(app: AppHandle, desk: State<'_, Desk>) -> Result<(), String> {
    let session = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone());
    install::open_again(session.as_deref()).map_err(said)?;
    app.exit(0);
    Ok(())
}

/// Say something in a window of the system's own: for what goes wrong before there
/// is a window of narsil's to say it in.
pub fn tell(text: &str) {
    native::tell(text);
}

/// The whole conversation again: for a window that was told things out of their order.
#[tauri::command]
async fn resync(desk: State<'_, Desk>) -> Result<Value, String> {
    Ok(desk.talk.lock().await.patch(true))
}

/// What the side panel shows just now.
#[tauri::command]
async fn panel(desk: State<'_, Desk>, all: Option<bool>) -> Result<Value, String> {
    desk.panel(all.unwrap_or(false)).await.map_err(said)
}

#[tauri::command]
async fn vault_notes(desk: State<'_, Desk>) -> Result<Value, String> {
    desk.vault_notes().await.map_err(said)
}

#[tauri::command]
async fn vault_find(desk: State<'_, Desk>, query: String) -> Result<Value, String> {
    desk.vault_find(query).await.map_err(said)
}

/// An image pasted into the window: the bytes come as they are, and a file is made of them.
#[tauri::command]
async fn keep_image(desk: State<'_, Desk>, request: tauri::ipc::Request<'_>) -> Result<Value, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else { return Err("the image did not arrive as bytes".into()) };
    native::keep_image(&desk.paths, bytes).map_err(said)
}

/// The image on the system's clipboard, for a paste that brought the window none.
#[tauri::command]
async fn clipboard_image(desk: State<'_, Desk>) -> Result<Value, String> {
    native::clipboard_image(&desk.paths).await.map_err(said)
}

/// Files dropped on the window.
#[tauri::command]
async fn adopt(paths: Vec<String>) -> Result<Vec<Value>, String> {
    Ok(native::adopt(&paths))
}

/// An image a message carries, to show in the conversation.
#[tauri::command]
async fn thumb(path: String) -> Result<Value, String> {
    native::thumb(&path).map_err(said)
}

#[tauri::command]
async fn open_link(url: String) -> Result<(), String> {
    native::open_link(&url).map_err(said)
}

/// How large everything in the window is drawn: 1 is as designed.
#[tauri::command]
async fn zoom(app: AppHandle, level: f64) -> Result<(), String> {
    let Some(window) = app.get_webview_window("main") else { return Ok(()) };
    window.set_zoom(level.clamp(0.5, 3.0)).map_err(|e| e.to_string())
}

/// For the documentation's pictures, beside NARSIL_UI_DEMO: with NARSIL_UI_DRIVE naming a
/// file, a debug build runs each line added to it as a script in the page. A Mac has no
/// WebDriver for a window like this one, and this is what docs/screenshots/desktop-mac.py
/// drives it with.
fn drive(window: tauri::WebviewWindow) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Some(file) = std::env::var_os("NARSIL_UI_DRIVE") else { return };
    std::thread::spawn(move || {
        let mut done = 0;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            // Only whole lines: the last may still be being written.
            let whole = text.rfind('\n').map_or(0, |at| at + 1);
            for line in text.get(done..whole).unwrap_or_default().lines() {
                if window.eval(line).is_err() {
                    return;
                }
            }
            done = done.max(whole);
        }
    });
}

/// The subagents, with those at work said to be. The record of one that has started and not
/// ended reads as cut off, which it is only if its session is not running.
fn at_work(store: &Store, mut agents: Vec<crate::store::AgentInfo>) -> Vec<crate::store::AgentInfo> {
    for a in agents.iter_mut().filter(|a| a.state == "interrupted" && a.ended_at == 0) {
        if store.require_session(&a.id).is_ok_and(|s| s.run_state == "running") {
            a.state = "running".into();
        }
    }
    agents
}

/// Open the window and stay until it is closed. Runs on the thread it is called
/// from, which on macOS has to be the first.
pub fn run(open: Open) -> Result<()> {
    let paths = Paths::resolve();
    paths.ensure()?;
    let store = Store::open(&paths.db_file())?;
    let desk = Desk { paths, open, store, conn: Arc::new(Mutex::new(None)), opening: Mutex::new(()), restarting: Arc::new(AtomicBool::new(false)), shells: AtomicU64::new(0), talk: Arc::new(Mutex::new(Talk::default())), pending_model: Mutex::new(None), pending_mode: Mutex::new(None), place: Mutex::new(None), recorder: Mutex::new(None), packs: Arc::default(), #[cfg(feature = "k8s")] cluster: Mutex::new(None) };
    // The cluster is read through the context the TUI was last told to use.
    #[cfg(feature = "k8s")]
    if let Some(choice) = crate::config::Config::load(&desk.paths).ok().and_then(|cfg| crate::k8s::resolve(&cfg.tui.kube_context).ok()) {
        crate::k8s::choose(choice);
    }
    // The packs' own commands are offered beside narsil's.
    desk.packs.take_up(&desk.paths);
    let (width, height) = native::size_kept(&desk.paths).unwrap_or((1180.0, 780.0));
    let kept_in = desk.paths.clone();
    native::name_the_application();
    native::path_of_the_shell();
    install::keep_listed();
    tauri::Builder::default()
        .manage(desk)
        .invoke_handler(tauri::generate_handler![
            boot, sessions, open_session, send, resend, new_session, interrupt, approve, command, bar, panel, resync, daemon_state, update_check, update_run, reopen, keep_image, clipboard_image, adopt, thumb, open_link, zoom, vault_notes, vault_find, sessions_find, row_of,
            directories, welcome::setup_questions, welcome::setup_local, welcome::setup_models, welcome::setup_try, welcome::setup_keep, welcome::setup_folder
        ])
        .setup(move |app| {
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("narsil")
                .inner_size(width, height)
                .min_inner_size(640.0, 420.0)
                // The window shows narsil and nothing else: a link is opened where links are
                // opened, and no click of any kind takes the window itself to another page.
                .on_navigation(|url| matches!(url.scheme(), "tauri" | "about") || url.host_str() == Some("tauri.localhost"));
            // On a Mac the window has no title bar of its own: the sidebar runs to the
            // top and the traffic lights sit in it, as in the system's own applications.
            #[cfg(target_os = "macos")]
            let window = window.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
            let window = window.build()?;
            drive(window);
            Ok(())
        })
        .on_window_event(move |window, event| {
            // The size it is closed at is the size it next opens at.
            if let (tauri::WindowEvent::CloseRequested { .. }, Ok(size), Ok(scale)) = (event, window.inner_size(), window.scale_factor()) {
                let size = size.to_logical::<f64>(scale);
                native::keep_size(&kept_in, size.width, size.height);
            }
        })
        .run(tauri::generate_context!())
        .map_err(|e| anyhow!("the window could not be opened: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Block, MsgKind, Role};

    fn said(id: i64, role: Role, text: &str) -> StoredMessage {
        StoredMessage { id, role, kind: MsgKind::Message, blocks: vec![Block::Text { text: text.into() }], created_at: 0 }
    }

    #[test]
    fn a_sessions_work_is_shown_in_the_trees_it_belongs_to() {
        let item = |id: &str, parent: Option<&str>| crate::work::Item { id: id.into(), parent: parent.map(String::from), ..Default::default() };
        // Two trees: this session did one task of the first, and nothing of the second.
        let work = vec![item("plan", None), item("a", Some("plan")), item("b", Some("plan")), item("b1", Some("b")), item("other", None), item("o1", Some("other"))];
        let shown = |own: &[&str]| {
            let mut ids: Vec<String> = related(&work, &|i| own.contains(&i.id.as_str())).into_iter().collect();
            ids.sort();
            ids
        };
        // What it did, what that is under, and what is under that; not the task beside it.
        assert_eq!(shown(&["b"]), ["b", "b1", "plan"]);
        // The plan itself: the whole of its tree.
        assert_eq!(shown(&["plan"]), ["a", "b", "b1", "plan"]);
        assert_eq!(shown(&["b1"]), ["b", "b1", "plan"]);
        assert!(shown(&[]).is_empty());
    }

    #[test]
    fn a_subagent_at_work_is_not_said_to_be_interrupted() {
        let store = Store::open_memory().unwrap();
        let parent = store.create_session(crate::store::NewSession { cwd: "/w".into(), model: "p/m".into(), ..Default::default() }).unwrap();
        let child = store.create_session(crate::store::NewSession { parent: Some(parent.clone()), kind: "subagent".into(), cwd: "/w".into(), model: "p/m".into(), ..Default::default() }).unwrap();
        store.subagent_add(&child.id, "call_1", "write the lexer", "").unwrap();
        let state = || at_work(&store, store.subagents(&parent.id).unwrap())[0].state.clone();
        assert_eq!(state(), "queued");
        store.subagent_started(&child.id).unwrap();
        store.set_run_state(&child.id, "running").unwrap();
        assert_eq!(state(), "running");
        // The daemon went away in the middle of it.
        store.mark_running_as_interrupted().unwrap();
        assert_eq!(state(), "interrupted");
    }

    #[test]
    fn a_row_is_found_by_the_message_it_was_made_from() {
        let mut talk = Talk::default();
        talk.message(&said(10, Role::User, "add a health check"));
        // A note comes between two messages, and a command run from the window is not yet the agent's.
        talk.push(Item::Note { text: "the daemon was restarted".into() });
        talk.push(Item::Shell { id: "s1".into(), command: "ls".into(), host: None, output: None, is_error: false, seen: false });
        talk.message(&said(14, Role::Assistant, "done"));
        let keys: Vec<(u64, i64)> = talk.entries.iter().map(|e| (e.key, e.msg)).collect();
        assert_eq!(keys, [(1, 10), (2, 14), (3, 0), (4, 14)]);
        assert_eq!(talk.row_of(10), Some(1));
        // A message that made no row of its own is found at the first row after it.
        assert_eq!(talk.row_of(12), Some(2));
        assert_eq!(talk.row_of(14), Some(2));
        assert_eq!(talk.row_of(15), None);
        // The command is still to be claimed by the message that is it.
        assert!(talk.claim_shell("ls", 16));
    }
}
