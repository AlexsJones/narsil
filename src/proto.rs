//! Wire protocol between the daemon and its clients (TUI, CLI): JSON lines
//! over a Unix socket. Clients send `Request`s; the daemon answers each with a
//! `Reply` and pushes `Envelope`s for the session a client is attached to.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::{AgentInfo, Goal};
use crate::types::StoredMessage;

#[derive(Serialize, Deserialize, Debug)]
pub struct Request {
    pub id: u64,
    /// Nested rather than flattened: several commands have an `id` of their own.
    pub cmd: Command,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Ping,
    Status,
    Shutdown,
    Reload,
    SessionCreate { cwd: String, title: Option<String>, model: Option<String> },
    /// Session info, full message history, and anything awaiting approval.
    SessionGet { id: String },
    /// Receive live events for this session tree. One attachment per connection.
    Attach { id: String },
    /// `images` are paths to image files on this machine, sent to the model
    /// with the text (`attach::marked` reads them from it).
    Send {
        session: String,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<String>,
    },
    /// Stop the current run. For a goal's session this also pauses the goal.
    Interrupt { session: String },
    /// Continue a session from wherever its transcript left off.
    Resume { session: String },
    Approve { id: String, decision: String },
    SetMode { session: String, mode: String },
    SetModel { session: String, model: String },
    /// Move a session to another directory.
    SetDir { session: String, dir: String },
    /// Put a session in another place: a directory on this machine, or
    /// `host:/dir` on one reached over SSH (as `SshOpen` answers with).
    SetPlace { session: String, place: String },
    /// A shell command the user runs themselves (`!` in the TUI): where the
    /// session is, on this machine or on its host, or in `place` with no
    /// session. Answers with `output`, `is_error`, and `noted`: whether the
    /// session's transcript now shows it to the agent (not while it is at
    /// work). `id` is the client's name for it, to stop it by.
    Shell { session: Option<String>, place: String, command: String, id: String, auth_sock: String },
    /// Stop a command started with `Shell`.
    ShellStop { id: String },
    /// The hosts a session can work on over SSH (`[remote::Listed]`): those of
    /// config.toml, then the `Host`s of ~/.ssh/config.
    SshHosts,
    /// Reach a host and look at a directory there (its home, or the one
    /// config.toml gives it, when `dir` is empty). Answers with `place`, to
    /// start a session in or move one to, and `host`, what the host said of
    /// itself (`remote::Probe`). `auth_sock` is the ssh agent of the client's
    /// own terminal, which a daemon started by systemd does not know of.
    SshOpen {
        host: String,
        #[serde(default)]
        dir: String,
        #[serde(default)]
        auth_sock: String,
    },
    /// Keep a host in config.toml, new or changed. Answers with the hosts.
    SshSave { name: String, host: crate::config::SshHost },
    /// Take a host out of config.toml. Answers with the hosts.
    SshRemove { name: String },
    /// Drop what is unfinished in the plan of the project at this directory.
    WorkClear { cwd: String },
    /// Every configured provider with the models it offers right now.
    Models,
    /// Change the model that new sessions (`default`) or subagents (`subagent`)
    /// use. Saved to config.toml. An empty subagent model means "the session's".
    SetConfigModel { role: String, model: String },
    Compact { session: String },
    GoalAdd { objective: String, cwd: String, model: Option<String> },
    GoalAction { id: String, action: String },
    /// Every configured MCP server and where it stands (`[mcp::ServerInfo]`).
    McpServers,
    /// Model and tool calls by channel over the last `span_ms`, in `buckets`
    /// buckets: an `activity::Snapshot`, for the activity visualiser.
    Activity { span_ms: i64, buckets: usize },
    /// Do something to an MCP server: enable, disable, refresh, login, logout
    /// or remove. Answers with the servers as they then stand. Refreshing and
    /// signing in carry on in the background; their progress shows in the
    /// server's state.
    McpAction { name: String, action: String },
    /// Add an MCP server to config.toml and reach it.
    McpAdd { name: String, server: crate::config::McpServerConfig },
    /// Call one of an MCP server's tools for the user, outside any session:
    /// a pack's slash command. Answers with the tool's text, whether it is an
    /// error, and its structured content (`null` if it gave none).
    /// Only a pack's server, and only a tool one of the pack's commands names
    /// or the server marks read-only. One at a time for each client: a call
    /// made while another is under way stops that one, which answers with an error.
    McpCall { server: String, tool: String, input: Value },
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ServerMsg {
    Reply {
        id: u64,
        ok: bool,
        #[serde(default)]
        data: Value,
        #[serde(default)]
        error: String,
    },
    Push(Envelope),
}

/// An event plus where it came from. `root` is the session tree it belongs to
/// (empty for global events); `session` may be a subagent inside that tree.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Envelope {
    pub root: String,
    pub session: String,
    pub agent: Option<String>,
    pub event: Event,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    TextDelta { text: String },
    ThinkingDelta { text: String },
    /// The partial reply shown so far was discarded (retry or interrupt).
    StreamReset,
    /// A message was committed to the transcript.
    Message { msg: StoredMessage },
    ToolStart { id: String, name: String, input: Value },
    ToolEnd { id: String, is_error: bool, output: String },
    RunState { state: String },
    Usage { context_tokens: i64, input_tokens: i64, output_tokens: i64 },
    Approval {
        id: String,
        tool: String,
        summary: String,
        /// The MCP server asking, when the question is a server's own and
        /// not narsil's permission check.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked_by: Option<String>,
    },
    ApprovalDone { id: String },
    Notice { level: String, text: String },
    Goal { goal: Goal },
    /// The work items of a project changed. Sent to every client; each keeps
    /// the ones for the project it is showing.
    Work { project: String, items: Vec<crate::work::Item> },
    /// A subagent was created, started, or finished. `info` is its full current record.
    Agent { info: Box<AgentInfo> },
    SessionChanged,
}

/// A configured backend and what it offers, for choosing a model.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct ProviderModels {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub models: Vec<String>,
    /// Why the list could not be fetched; empty when it could.
    pub error: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ApprovalInfo {
    pub id: String,
    pub session: String,
    pub agent: Option<String>,
    pub tool: String,
    pub summary: String,
    /// The MCP server asking, when the question is a server's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_survives_the_wire() {
        // Commands carrying their own `id` must not collide with the request id.
        let cmds = vec![
            Command::Ping,
            Command::Attach { id: "abc".into() },
            Command::SessionGet { id: "abc".into() },
            Command::Approve { id: "appr".into(), decision: "allow".into() },
            Command::GoalAction { id: "g1".into(), action: "pause".into() },
            Command::Send { session: "s".into(), text: "hi\nthere".into(), images: Vec::new() },
            Command::Send { session: "s".into(), text: "look".into(), images: vec!["/tmp/a.png".into()] },
            Command::SessionCreate { cwd: "/w".into(), title: None, model: Some("p/m".into()) },
            Command::Models,
            Command::SshHosts,
            Command::SshOpen { host: "devbox".into(), dir: String::new(), auth_sock: "/run/agent".into() },
            Command::SetPlace { session: "s".into(), place: "devbox:/srv/app".into() },
            Command::Shell { session: None, place: "devbox:/srv/app".into(), command: "ls".into(), id: "1".into(), auth_sock: String::new() },
            Command::ShellStop { id: "1".into() },
            Command::SetConfigModel { role: "subagent".into(), model: String::new() },
        ];
        for (n, cmd) in cmds.into_iter().enumerate() {
            let line = serde_json::to_string(&Request { id: n as u64 + 7, cmd: cmd.clone() }).unwrap();
            assert!(!line.contains('\n'), "one request per line");
            let back: Request = serde_json::from_str(&line).unwrap();
            assert_eq!(back.id, n as u64 + 7);
            assert_eq!(serde_json::to_string(&back.cmd).unwrap(), serde_json::to_string(&cmd).unwrap());
        }
    }
}
