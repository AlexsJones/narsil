//! What a conversation is made of, whichever front end shows it. The TUI and
//! the desktop window both keep a list of [`Item`]s and both are told about
//! the same messages and events, so how a message becomes items is written
//! once, here, and each front end only says where its items are kept.

use serde::Serialize;
use serde_json::Value;

use crate::store::AgentInfo;
use crate::types::{Block, MsgKind, Role, StoredMessage};
use crate::util::first_line;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Item {
    User { text: String },
    Assistant { text: String },
    Thinking { text: String },
    Tool {
        id: String,
        name: String,
        input: Value,
        output: Option<String>,
        is_error: bool,
        running: bool,
        /// For `spawn_agents`: the subagents this call created, as they stand now.
        agents: Vec<AgentInfo>,
    },
    Note { text: String },
    /// A shell command the user ran themselves, with `!`: where (the host, when
    /// it was on another machine), what it printed once it has ended, and
    /// whether the agent has been shown it.
    Shell { id: String, command: String, host: Option<String>, output: Option<String>, is_error: bool, seen: bool },
    /// What a request used, once it is done: `request` is the message that asked.
    Receipt { request: i64, text: String },
    Error { text: String },
    Divider { text: String },
}

/// Where a front end keeps the items of the conversation it is showing.
pub trait Transcript {
    /// Add an item at the end.
    fn push(&mut self, item: Item);
    /// Change the tool call `id`, the latest one of that id. False if there is none.
    fn with_tool(&mut self, id: &str, change: &mut dyn FnMut(&mut Item)) -> bool;
    /// A command the user ran themselves was put on screen when it started, before
    /// the transcript had it: tie it to the message that now records it. False if
    /// it is not there, as when the session is read back later.
    fn claim_shell(&mut self, command: &str, msg: i64) -> bool;
    /// A goal said where it had got to, in the tool call `call` of message `msg`.
    fn milestone(&mut self, _text: String, _msg: i64, _call: &str) {}
    /// The call that said so was refused: it did not get there.
    fn unmilestone(&mut self, _call: &str) {}
}

fn tool(id: &str, name: &str, input: &Value, running: bool) -> Item {
    Item::Tool { id: id.to_string(), name: name.to_string(), input: input.clone(), output: None, is_error: false, running, agents: Vec::new() }
}

/// Add what a message committed to the transcript shows.
pub fn fold_message(t: &mut impl Transcript, m: &StoredMessage) {
    match (m.role, m.kind) {
        (Role::User, MsgKind::Compaction) => t.push(Item::Divider { text: "context compacted".into() }),
        (Role::User, MsgKind::Note) => {
            let text = crate::types::blocks_text(&m.blocks);
            // A command the user ran themselves is shown as one, not as a line about it.
            if let Some((at, command, output)) = crate::tools::shell::read_user_note(&text) {
                // The one just run is already on screen, put there when it was started.
                if !t.claim_shell(&command, m.id) {
                    let host = at.strip_prefix("on the host ").and_then(|rest| rest.split_once(", in ")).map(|(host, _)| host.to_string());
                    let is_error = output.lines().last().is_some_and(|l| l.starts_with('[') && l.ends_with(']'));
                    t.push(Item::Shell { id: String::new(), command, host, output: Some(output), is_error, seen: true });
                }
                return;
            }
            t.push(Item::Note { text: first_line(text.trim_start_matches("[narsil] "), 160) });
        }
        (Role::User, MsgKind::Message) => {
            for b in &m.blocks {
                match b {
                    Block::Text { text } => t.push(Item::User { text: text.clone() }),
                    Block::ToolResult { tool_use_id, content, is_error } => {
                        if *is_error {
                            // The call was refused (a goal declared complete with work still open, say).
                            t.unmilestone(tool_use_id);
                        }
                        t.with_tool(tool_use_id, &mut |item| {
                            if let Item::Tool { output, is_error: err, running, .. } = item {
                                if output.is_none() {
                                    *output = Some(content.clone());
                                    *err = *is_error;
                                }
                                *running = false;
                            }
                        });
                    }
                    _ => {}
                }
            }
        }
        (Role::Assistant, _) => {
            for b in &m.blocks {
                match b {
                    Block::Thinking { text, .. } if !text.trim().is_empty() => t.push(Item::Thinking { text: text.clone() }),
                    Block::Text { text } if !text.trim().is_empty() => t.push(Item::Assistant { text: text.clone() }),
                    Block::ToolUse { id, name, input, .. } => {
                        let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
                        match name.as_str() {
                            "goal_update" => t.milestone(field("note"), m.id, id),
                            "goal_complete" => t.milestone(format!("completed: {}", field("summary")), m.id, id),
                            "goal_blocked" => t.milestone(format!("blocked: {}", field("reason")), m.id, id),
                            _ => {}
                        }
                        if !t.with_tool(id, &mut |_| {}) {
                            t.push(tool(id, name, input, false));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// A tool call began: it is running, and on screen if it was not.
pub fn fold_tool_start(t: &mut impl Transcript, id: &str, name: &str, input: &Value) {
    let known = t.with_tool(id, &mut |item| {
        if let Item::Tool { running, .. } = item {
            *running = true;
        }
    });
    if !known {
        t.push(tool(id, name, input, true));
    }
}

/// A tool call ended with `output`.
pub fn fold_tool_end(t: &mut impl Transcript, id: &str, is_error: bool, output: String) {
    let mut output = Some(output);
    t.with_tool(id, &mut |item| {
        if let Item::Tool { output: o, is_error: err, running, .. } = item {
            *o = output.take();
            *err = is_error;
            *running = false;
        }
    });
}
