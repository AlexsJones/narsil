//! The /mcp window: the MCP servers, where each stands, and what can be done
//! to them. What it shows comes from the daemon, which holds the connections;
//! the window asks again every second or so while it is open.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::McpServerConfig;
use crate::mcp::{ServerInfo, State};

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Ask the daemon to do this to a server: enable, disable, refresh, login, logout or remove.
    Do { name: String, action: &'static str },
    /// Add this server.
    Add { name: String, server: McpServerConfig },
    /// Open this URL in the browser (a sign-in whose page was closed).
    Open(String),
}

pub struct McpView {
    pub servers: Vec<ServerInfo>,
    /// Whether the daemon has answered yet.
    pub loaded: bool,
    pub sel: usize,
    /// The server being added, as typed.
    pub typing: Option<String>,
    /// What came of the last thing asked, or why it could not be done.
    pub said: String,
    /// A server `x` was pressed on once: pressing it again removes it.
    removing: Option<String>,
    /// When the daemon was last asked how the servers stand, and whether it is being asked now.
    asked: Option<Instant>,
    pub asking: bool,
}

impl McpView {
    pub fn new() -> McpView {
        McpView { servers: Vec::new(), loaded: false, sel: 0, typing: None, said: String::new(), removing: None, asked: None, asking: false }
    }

    /// Whether it is time to ask the daemon again; if so, that is noted as done.
    pub fn due(&mut self) -> bool {
        if self.asking || self.asked.is_some_and(|at| at.elapsed() < Duration::from_millis(1200)) {
            return false;
        }
        self.asked = Some(Instant::now());
        self.asking = true;
        true
    }

    /// The servers as the daemon reports them now.
    pub fn set(&mut self, servers: Vec<ServerInfo>) {
        self.servers = servers;
        self.loaded = true;
        self.sel = self.sel.min(self.servers.len());
    }

    fn selected(&self) -> Option<&ServerInfo> {
        self.servers.get(self.sel)
    }

    pub fn title(&self) -> String {
        "mcp servers".to_string()
    }

    pub fn hint(&self) -> &'static str {
        match (&self.typing, self.selected()) {
            (Some(_), _) => "enter add · esc leave it",
            (None, None) => "↑↓ · enter add a server · esc close",
            (None, Some(s)) if matches!(s.state, State::SigningIn(_)) => "enter open the sign-in page again · s cancel · ↑↓ · esc close",
            (None, Some(s)) if wants_sign_in(s) => "enter sign in · space on/off · r refresh · s sign out · x remove · a add · esc",
            (None, Some(s)) if s.oauth => "enter connect · space on/off · r refresh · l sign in · s sign out · x remove · a add · esc",
            (None, Some(_)) => "enter connect · space on/off · r refresh · x remove · a add · esc close",
        }
    }

    pub fn lines(&self) -> Vec<String> {
        let width = self.servers.iter().map(|s| s.name.chars().count()).max().unwrap_or(0);
        let mut lines: Vec<String> = self
            .servers
            .iter()
            .map(|s| {
                let mark = match &s.state {
                    State::Ready => "●",
                    State::Disabled => "○",
                    State::Failed(_) | State::NeedsLogin => "!",
                    State::Connecting | State::SigningIn(_) | State::Idle => "…",
                };
                let from = if s.pack.is_empty() { String::new() } else { format!("   (from the {} pack)", s.pack) };
                format!("{mark} {:<width$}  {}   {}{from}", s.name, status(s), s.target)
            })
            .collect();
        lines.push(match &self.typing {
            Some(text) => format!("+ {text}▏"),
            None => "+ add a server".to_string(),
        });
        let mut notes = Vec::new();
        if !self.loaded {
            notes.push("~ asking the daemon…".to_string());
        }
        if self.loaded && self.servers.is_empty() && self.typing.is_none() {
            notes.push("~ no servers yet: enter, then `notion` adds Notion's, `gmail` Gmail".to_string());
        }
        if self.typing.is_some() {
            notes.push("~ name, then a url (remote) or a command and its arguments (local):".to_string());
            notes.push("~   notion  ·  gmail  ·  linear https://mcp.linear.app/mcp  ·  files npx -y @modelcontextprotocol/server-filesystem ~/docs".to_string());
        }
        for s in &self.servers {
            match &s.state {
                State::SigningIn(url) if url.is_empty() => notes.push(format!("{}: finding where to sign in…", s.name)),
                State::SigningIn(_) => notes.push(format!("{}: approve narsil in the browser that opened (enter opens it again)", s.name)),
                State::Failed(why) => notes.push(format!("{}: {why}", s.name)),
                _ => {}
            }
        }
        if let Some(name) = &self.removing {
            notes.push(format!("press x again to remove {name}, with its sign-in"));
        }
        if !self.said.is_empty() {
            notes.push(self.said.clone());
        }
        if !notes.is_empty() {
            lines.push(String::new());
            lines.extend(notes);
        }
        lines
    }

    pub fn key(&mut self, key: KeyEvent) -> Act {
        let held = key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Act::Close;
        }
        if let Some(text) = &mut self.typing {
            match key.code {
                KeyCode::Esc => {
                    self.typing = None;
                    self.said.clear();
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if !held => text.push(c),
                KeyCode::Enter => match parse_add(text) {
                    Ok((name, server)) => {
                        self.typing = None;
                        self.said = format!("adding {name}…");
                        return Act::Add { name, server };
                    }
                    Err(why) => self.said = why,
                },
                _ => {}
            }
            return Act::Nothing;
        }
        let removing = self.removing.take();
        let last = self.servers.len();
        let Some(server) = self.selected().cloned() else {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
                KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
                KeyCode::Home => self.sel = 0,
                KeyCode::Enter | KeyCode::Char('a') => self.start_adding(),
                _ => {}
            }
            return Act::Nothing;
        };
        let name = server.name.clone();
        let act = |action: &'static str| Act::Do { name: name.clone(), action };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1).min(last),
            KeyCode::Home => self.sel = 0,
            KeyCode::End => self.sel = last,
            KeyCode::Char('a') => self.start_adding(),
            KeyCode::Char(' ') => return act(if server.enabled { "disable" } else { "enable" }),
            KeyCode::Char('r') if server.enabled => return act("refresh"),
            KeyCode::Char('l') if server.oauth => return act("login"),
            KeyCode::Char('s') if server.oauth => return act("logout"),
            KeyCode::Char('x') if removing.as_deref() == Some(name.as_str()) => return act("remove"),
            KeyCode::Char('x') => self.removing = Some(name.clone()),
            KeyCode::Enter => {
                return match &server.state {
                    State::SigningIn(url) if !url.is_empty() => Act::Open(url.clone()),
                    State::SigningIn(_) => Act::Nothing,
                    State::Disabled => act("enable"),
                    State::NeedsLogin if server.oauth => act("login"),
                    _ if wants_sign_in(&server) => act("login"),
                    _ => act("refresh"),
                };
            }
            _ => {}
        }
        Act::Nothing
    }

    fn start_adding(&mut self) {
        self.sel = self.servers.len();
        self.typing = Some(String::new());
        self.said.clear();
    }
}

/// Whether the obvious next step for a server that answers is signing in:
/// Google's list their tools to anyone, so they look connected before it.
fn wants_sign_in(s: &ServerInfo) -> bool {
    s.oauth && s.signed_in.is_none() && crate::mcp::wants_own_client(&McpServerConfig { url: s.target.clone(), ..Default::default() })
}

/// How a server stands, in a few words: its state, its sign-in, its tools.
fn status(s: &ServerInfo) -> String {
    let mut parts = vec![s.state.label()];
    if matches!(s.state, State::Failed(_)) {
        parts[0] = "failed".to_string();
    }
    if s.oauth && !matches!(s.state, State::NeedsLogin | State::SigningIn(_)) {
        parts.push(match &s.signed_in {
            Some(account) if !account.is_empty() => format!("signed in ({account})"),
            Some(_) => "signed in".to_string(),
            None => "not signed in".to_string(),
        });
    }
    parts.push(format!("{} tool{}", s.tools, if s.tools == 1 { "" } else { "s" }));
    parts.join(" · ")
}

/// A server as typed: its name, then a url, a command line, or nothing for a
/// service narsil knows (`notion`, `gmail`).
pub fn parse_add(text: &str) -> Result<(String, McpServerConfig), String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let Some((name, rest)) = words.split_first() else { return Err("type a name first".to_string()) };
    let server = match rest {
        [] => crate::mcp::preset(name)
            .ok_or_else(|| format!("give {name} a url or a command after its name (only {} are known without one)", crate::mcp::KNOWN))?,
        [url] if url.starts_with("http://") || url.starts_with("https://") => McpServerConfig { url: url.to_string(), ..Default::default() },
        [program, args @ ..] => McpServerConfig {
            command: crate::util::expand_tilde(program).to_string_lossy().into_owned(),
            args: args.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        },
    };
    crate::mcp::validate(name, &server).map_err(|e| e.to_string())?;
    Ok((name.to_string(), server))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(view: &mut McpView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn server(name: &str, state: State, oauth: bool) -> ServerInfo {
        ServerInfo {
            name: name.into(),
            target: format!("https://{name}.example/mcp"),
            enabled: state != State::Disabled,
            state,
            oauth,
            tools: 3,
            signed_in: None,
            pack: String::new(),
        }
    }

    fn view() -> McpView {
        let mut v = McpView::new();
        v.set(vec![server("notion", State::NeedsLogin, true), server("files", State::Ready, false), server("old", State::Disabled, false)]);
        v
    }

    #[test]
    fn servers_are_listed_with_how_they_stand() {
        let v = view();
        let lines = v.lines();
        assert_eq!(lines[0], "! notion  needs sign-in · 3 tools   https://notion.example/mcp");
        assert_eq!(lines[1], "● files   connected · 3 tools   https://files.example/mcp");
        assert!(lines[2].starts_with("○ old") && lines[2].contains("disabled"));
        assert_eq!(lines[3], "+ add a server");
        let mut empty = McpView::new();
        assert!(empty.lines().iter().any(|l| l.contains("asking the daemon")));
        empty.set(Vec::new());
        assert!(empty.lines().iter().any(|l| l.contains("`notion` adds Notion's")));
    }

    #[test]
    fn keys_act_on_the_server_under_the_cursor() {
        let mut v = view();
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Do { name: "notion".into(), action: "login" }, "enter signs in where that is wanted");
        assert_eq!(press(&mut v, KeyCode::Char('s')), Act::Do { name: "notion".into(), action: "logout" });
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Char(' ')), Act::Do { name: "files".into(), action: "disable" });
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Do { name: "files".into(), action: "refresh" });
        assert_eq!(press(&mut v, KeyCode::Char('l')), Act::Nothing, "a local server has no sign-in");
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Do { name: "old".into(), action: "enable" });
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Nothing, "a disabled server is not reached");

        // Removing takes x twice in a row.
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Nothing);
        assert!(v.lines().iter().any(|l| l.contains("press x again to remove old")));
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Do { name: "old".into(), action: "remove" });
        press(&mut v, KeyCode::Char('x'));
        press(&mut v, KeyCode::Up);
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Nothing, "another key in between starts over");
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
    }

    #[test]
    fn enter_signs_in_a_google_server_that_answers_but_is_not_signed_in() {
        let mut v = McpView::new();
        // Google lists its tools to anyone, so it is connected before it is signed in.
        let mut g = server("gmail", State::Ready, true);
        g.target = "https://gmailmcp.googleapis.com/mcp/v1".into();
        v.set(vec![g]);
        assert!(v.hint().contains("enter sign in"), "{:?}", v.hint());
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Do { name: "gmail".into(), action: "login" });
        // The same server, signed in, connects instead of signing in again.
        let mut g = server("gmail", State::Ready, true);
        g.target = "https://gmailmcp.googleapis.com/mcp/v1".into();
        g.signed_in = Some("you@gmail.com".into());
        v.set(vec![g]);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Do { name: "gmail".into(), action: "refresh" });
    }

    #[test]
    fn a_sign_in_under_way_can_have_its_page_opened_again() {
        let mut v = McpView::new();
        v.set(vec![server("notion", State::SigningIn(String::new()), true)]);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert!(v.lines().iter().any(|l| l.contains("finding where to sign in")));
        v.set(vec![server("notion", State::SigningIn("https://notion.example/authorize?x=1".into()), true)]);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Open("https://notion.example/authorize?x=1".into()));
        assert!(v.lines()[0].contains("waiting for sign-in"));
    }

    #[test]
    fn a_server_is_added_by_typing_it() {
        let mut v = view();
        press(&mut v, KeyCode::Char('a'));
        assert_eq!(v.sel, 3);
        // Letters are text while typing, not keys of the window.
        for c in "notion".chars() {
            assert_eq!(press(&mut v, KeyCode::Char(c)), Act::Nothing);
        }
        assert_eq!(v.lines()[3], "+ notion▏");
        match press(&mut v, KeyCode::Enter) {
            Act::Add { name, server } => assert_eq!((name.as_str(), server.url.as_str()), ("notion", crate::mcp::NOTION_URL)),
            other => panic!("{other:?}"),
        }
        assert!(v.typing.is_none());

        press(&mut v, KeyCode::Enter);
        for c in "what".chars() {
            press(&mut v, KeyCode::Char(c));
        }
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert!(v.typing.is_some() && v.said.contains("only `notion` and `gmail` are known"), "{}", v.said);
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Nothing);
        assert!(v.typing.is_none() && v.said.is_empty());
    }

    #[test]
    fn what_is_typed_becomes_a_remote_or_a_local_server() {
        let (name, s) = parse_add("linear https://mcp.linear.app/mcp").unwrap();
        assert_eq!((name.as_str(), s.url.as_str(), s.command.as_str()), ("linear", "https://mcp.linear.app/mcp", ""));
        let (_, s) = parse_add("  files npx -y server  /tmp ").unwrap();
        assert_eq!((s.command.as_str(), s.args.clone()), ("npx", vec!["-y".to_string(), "server".into(), "/tmp".into()]));
        assert!(parse_add("").is_err());
        assert!(parse_add("bad/name https://x.example").unwrap_err().contains("server name"));
    }
}
