//! The /ssh window: the machines a session can work on, which of them this
//! session is on, and a page on what working on another machine means. The
//! hosts come from the daemon, which keeps config.toml; reaching one is the
//! daemon's doing too, since it is the daemon that will work there.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::SshHost;
use crate::remote::{self, Listed, MARK};

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Move the session to this host, into the directory config.toml gives it or its home.
    Go(String),
    /// Bring the session back to this machine.
    Home,
    /// Reach the host and say what is there, without moving.
    Test(String),
    /// Keep this host in config.toml, new or changed.
    Save { name: String, host: SshHost },
    Remove(String),
}

pub struct SshView {
    pub hosts: Vec<Listed>,
    /// The hosts of config.toml as they are kept, to put one back in the window to change.
    kept: BTreeMap<String, SshHost>,
    /// Whether the daemon has answered yet.
    pub loaded: bool,
    /// Row 0 is this machine, then the hosts, then the row that adds one.
    pub sel: usize,
    /// The host being added or changed, as typed.
    pub typing: Option<String>,
    /// What came of the last thing asked, or why it could not be done.
    pub said: String,
    /// A host `x` was pressed on once: pressing it again removes it.
    removing: Option<String>,
    /// The host the session on screen works on; None on this machine.
    pub on: Option<String>,
    /// The directory the session comes back to on this machine.
    pub home: String,
    /// The page that explains, in place of the hosts.
    pub about: bool,
    /// How far down that page has been read.
    pub scroll: usize,
}

impl SshView {
    pub fn new(here: &str, home: &str, kept: BTreeMap<String, SshHost>) -> SshView {
        SshView {
            hosts: Vec::new(),
            kept,
            loaded: false,
            sel: 0,
            typing: None,
            said: String::new(),
            removing: None,
            on: remote::split(here).map(|(host, _)| host.to_string()),
            home: home.to_string(),
            about: false,
            scroll: 0,
        }
    }

    /// The hosts as the daemon reports them now, and as config.toml keeps them.
    pub fn set(&mut self, hosts: Vec<Listed>, kept: BTreeMap<String, SshHost>) {
        let first = !self.loaded;
        self.hosts = hosts;
        self.kept = kept;
        self.loaded = true;
        // Start on the machine the session is on.
        if first {
            self.sel = self.on.as_ref().and_then(|on| self.hosts.iter().position(|h| &h.name == on)).map(|i| i + 1).unwrap_or(0);
        }
        self.sel = self.sel.min(self.hosts.len() + 1);
    }

    /// The session moved: `here` is its working directory now.
    pub fn moved(&mut self, here: &str) {
        self.on = remote::split(here).map(|(host, _)| host.to_string());
    }

    fn selected(&self) -> Option<&Listed> {
        self.sel.checked_sub(1).and_then(|i| self.hosts.get(i))
    }

    pub fn title(&self) -> String {
        match (&self.on, self.about) {
            (_, true) => "ssh · working on another machine".to_string(),
            (Some(host), _) => format!("ssh · {MARK} this session works on {host}"),
            (None, _) => "ssh · this session works on this machine".to_string(),
        }
    }

    pub fn hint(&self) -> &'static str {
        if self.about {
            return "↑↓ read · ? the hosts · esc close";
        }
        match (&self.typing, self.sel, self.selected()) {
            (Some(_), _, _) => "enter keep it · esc leave it",
            (None, 0, _) if self.on.is_some() => "enter come back to this machine · ↑↓ · a add · ? about · esc close",
            (None, 0, _) => "↑↓ choose a host · a add · ? about · esc close",
            (None, _, None) => "enter add a host · ↑↓ · ? about · esc close",
            (None, _, Some(h)) if h.configured => "enter work there · t test · e change · x remove · a add · ? about · esc",
            (None, _, Some(_)) => "enter work there · t test · a add · ? about · esc close",
        }
    }

    /// The row the cursor is on, among the lines; None on the page that explains.
    pub fn at(&self) -> Option<usize> {
        (!self.about).then_some(self.sel)
    }

    pub fn lines(&self) -> Vec<String> {
        if self.about {
            return about().into_iter().skip(self.scroll).collect();
        }
        let width = self.hosts.iter().map(|h| h.name.chars().count()).max().unwrap_or(0).max("this machine".len());
        let reach = self.hosts.iter().map(|h| h.target.chars().count()).max().unwrap_or(0);
        let here = if self.on.is_none() { MARK } else { "⌂" };
        let mut lines = vec![format!("{here} {:<width$}  {}", "this machine", self.home)];
        for h in &self.hosts {
            let mark = match (self.on.as_deref() == Some(h.name.as_str()), h.configured) {
                (true, _) => MARK,
                (false, true) => "●",
                (false, false) => "·",
            };
            let dir = if h.dir.is_empty() { "~" } else { h.dir.as_str() };
            lines.push(format!("{mark} {:<width$}  {:<reach$}  {dir}", h.name, h.target).trim_end().to_string());
        }
        lines.push(match &self.typing {
            Some(text) => format!("+ {text}▏"),
            None => "+ add a host".to_string(),
        });
        let mut notes = Vec::new();
        if !self.loaded {
            notes.push("~ asking the daemon…".to_string());
        }
        if self.typing.is_some() {
            notes.push("~ name [user@]address[:port] [directory], or a name alone for a host ssh already knows:".to_string());
            notes.push("~   devbox alex@10.0.0.5:2222 /srv/app  ·  build build.example.org  ·  staging".to_string());
        } else if self.loaded && self.hosts.is_empty() {
            notes.push("~ no hosts yet: a adds one, and every Host of ~/.ssh/config is listed here by itself".to_string());
        }
        if self.typing.is_none() {
            notes.push(format!("~ {MARK} marks where this session works. On a host its shell and file tools act there, over ssh;"));
            notes.push("~ nothing is installed on it, and memory, the plan and the model stay here. ? says more.".to_string());
        }
        if let Some(name) = &self.removing {
            notes.push(format!("press x again to take {name} out of config.toml"));
        }
        if !self.said.is_empty() {
            notes.push(self.said.clone());
        }
        lines.push(String::new());
        lines.extend(notes);
        lines
    }

    pub fn key(&mut self, key: KeyEvent) -> Act {
        let held = key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Act::Close;
        }
        if self.about {
            let last = about().len().saturating_sub(1);
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
                KeyCode::Char('?') | KeyCode::Backspace | KeyCode::Left => self.about = false,
                KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => self.scroll = (self.scroll + 1).min(last),
                KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
                KeyCode::PageDown | KeyCode::Char(' ') => self.scroll = (self.scroll + 10).min(last),
                KeyCode::Home => self.scroll = 0,
                _ => {}
            }
            return Act::Nothing;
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
                KeyCode::Enter => match remote::parse_host(text) {
                    Ok((name, mut host)) => {
                        // What the window does not show of a host it is changing is kept as it was.
                        if let Some(was) = self.kept.get(&name) {
                            host.identity = was.identity.clone();
                            host.options = was.options.clone();
                        }
                        self.typing = None;
                        self.said = format!("keeping {name}…");
                        return Act::Save { name, host };
                    }
                    Err(why) => self.said = format!("{why:#}"),
                },
                _ => {}
            }
            return Act::Nothing;
        }
        let removing = self.removing.take();
        let last = self.hosts.len() + 1;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1).min(last),
            KeyCode::Home => self.sel = 0,
            KeyCode::End => self.sel = last,
            KeyCode::Char('?') => {
                self.about = true;
                self.scroll = 0;
            }
            KeyCode::Char('a') => self.start_typing(String::new()),
            _ => {}
        }
        let Some(host) = self.selected().cloned() else {
            return match key.code {
                KeyCode::Enter if self.sel == 0 && self.on.is_some() => {
                    self.said = "coming back…".to_string();
                    Act::Home
                }
                KeyCode::Enter if self.sel == 0 => {
                    self.said = "this session already works on this machine".to_string();
                    Act::Nothing
                }
                KeyCode::Enter => {
                    self.start_typing(String::new());
                    Act::Nothing
                }
                _ => Act::Nothing,
            };
        };
        match key.code {
            KeyCode::Enter if self.on.as_deref() == Some(host.name.as_str()) => self.said = format!("this session already works on {}", host.name),
            KeyCode::Enter => {
                self.said = format!("reaching {}…", host.name);
                return Act::Go(host.name);
            }
            KeyCode::Char('t') => {
                self.said = format!("reaching {}…", host.name);
                return Act::Test(host.name);
            }
            KeyCode::Char('e') if host.configured => {
                let line = self.kept.get(&host.name).map(|h| remote::unparse_host(&host.name, h)).unwrap_or_else(|| host.name.clone());
                self.start_typing(line);
            }
            KeyCode::Char('e') => self.said = format!("{} is ssh's own, from ~/.ssh/config: a adds a host of narsil's by that name to change it here", host.name),
            KeyCode::Char('x') if !host.configured => self.said = format!("{} is ssh's own, from ~/.ssh/config, and not narsil's to remove", host.name),
            KeyCode::Char('x') if self.on.as_deref() == Some(host.name.as_str()) => self.said = format!("this session works on {}: come back to this machine first", host.name),
            KeyCode::Char('x') if removing.as_deref() == Some(host.name.as_str()) => return Act::Remove(host.name),
            KeyCode::Char('x') => self.removing = Some(host.name),
            _ => {}
        }
        Act::Nothing
    }

    fn start_typing(&mut self, text: String) {
        self.sel = self.hosts.len() + 1;
        self.typing = Some(text);
        self.said.clear();
    }
}

/// What working on another machine is, for the page `?` opens: the same as docs/ssh.md says, shorter.
fn about() -> Vec<String> {
    let paragraphs: [(&str, &str); 6] = [
        (
            "What it does",
            "/ssh moves this session to another machine. From then on the shell and the file tools (bash, read_file, write_file, \
             edit_file, list_dir, glob, grep, change_directory) act on that host. Nothing of narsil's is installed there: each call \
             is one command sent through your own ssh and run by the host's sh. All it needs is a POSIX shell; with git and ripgrep \
             there, searches follow .gitignore.",
        ),
        (
            "What stays here",
            "The model, the journal of every step, memory, the work plan, goals, MCP servers and web_fetch are on this machine as \
             always. A crash or a closed terminal is survived the same way. Memory and work are filed under the place, written \
             host:/directory, so a later session on the same host and directory finds them. The host's own AGENTS.md is read from \
             the directory up.",
        ),
        (
            "Seeing it",
            "While a session works on a host, the header carries its name beside narsil's, the status line and the frame of the \
             input say so, and anything you are asked to approve says which machine it would run on.",
        ),
        (
            "Signing in",
            "ssh is run without a terminal, so it cannot ask for a password or a passphrase: use a key in your ssh agent, or name \
             a key file as the host's `identity` in config.toml. A host whose key ssh has never seen is refused: connect to it \
             once from a terminal first. One connection is kept open and shared by the calls that follow.",
        ),
        (
            "Hosts",
            "A host is typed as: name [user@]address[:port] [directory]. It is kept under [ssh.hosts] in config.toml, where a key \
             file and extra ssh options can be added. Every Host of ~/.ssh/config is listed too, and used as it is.",
        ),
        (
            "Elsewhere",
            "/ssh <host> [directory] goes straight there, /ssh off comes back. From a terminal: narsil --ssh <host>, narsil run --ssh \
             <host> \"…\", narsil goal add --ssh <host> \"…\", and narsil ssh list, add, rm and test. The whole of it is in docs/ssh.md.",
        ),
    ];
    let mut lines = Vec::new();
    for (heading, text) in paragraphs {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("# {heading}"));
        lines.extend(textwrap::wrap(text, 96).into_iter().map(|l| l.into_owned()));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(view: &mut SshView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn typed(view: &mut SshView, text: &str) {
        for c in text.chars() {
            assert_eq!(press(view, KeyCode::Char(c)), Act::Nothing);
        }
    }

    fn view(here: &str) -> SshView {
        let devbox = SshHost { host: "10.0.0.5".into(), user: "alex".into(), port: 2222, dir: "/srv/app".into(), identity: "~/.ssh/dev".into(), ..Default::default() };
        let kept = BTreeMap::from([("devbox".to_string(), devbox)]);
        let mut v = SshView::new(here, "/home/me/app", kept.clone());
        v.set(
            vec![
                Listed { name: "devbox".into(), target: "alex@10.0.0.5:2222".into(), dir: "/srv/app".into(), configured: true },
                Listed { name: "staging".into(), target: "~/.ssh/config".into(), dir: String::new(), configured: false },
            ],
            kept,
        );
        v
    }

    #[test]
    fn the_machines_are_listed_with_the_one_the_session_is_on_marked() {
        let v = view("/home/me/app");
        let lines = v.lines();
        assert_eq!(lines[0], "⇄ this machine  /home/me/app");
        assert_eq!(lines[1], "● devbox        alex@10.0.0.5:2222  /srv/app");
        assert_eq!(lines[2], "· staging       ~/.ssh/config       ~");
        assert_eq!(lines[3], "+ add a host");
        assert_eq!((v.sel, v.title().as_str()), (0, "ssh · this session works on this machine"));

        let v = view("devbox:/srv/app");
        assert_eq!(v.lines()[0], "⌂ this machine  /home/me/app");
        assert!(v.lines()[1].starts_with("⇄ devbox"));
        assert_eq!((v.sel, v.title().as_str()), (1, "ssh · ⇄ this session works on devbox"), "the window opens on the machine the session is on");
        let mut empty = SshView::new("/x", "/x", BTreeMap::new());
        assert!(empty.lines().iter().any(|l| l.contains("asking the daemon")));
        empty.set(Vec::new(), BTreeMap::new());
        assert!(empty.lines().iter().any(|l| l.contains("no hosts yet")));
    }

    #[test]
    fn enter_moves_the_session_and_brings_it_back() {
        let mut v = view("/home/me/app");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing, "already here");
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Go("devbox".into()));
        assert!(v.said.contains("reaching devbox"));
        assert_eq!(press(&mut v, KeyCode::Char('t')), Act::Test("devbox".into()));
        v.moved("devbox:/srv/app");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing, "already there");
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Go("staging".into()), "a Host of ~/.ssh/config is used as it is");
        press(&mut v, KeyCode::Home);
        assert!(v.hint().contains("come back to this machine"));
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Home);
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
    }

    #[test]
    fn a_host_is_added_changed_and_removed() {
        let mut v = view("/home/me/app");
        press(&mut v, KeyCode::Char('a'));
        typed(&mut v, "build ci@build.example:2200 ~/work");
        assert_eq!(v.lines()[3], "+ build ci@build.example:2200 ~/work▏");
        match press(&mut v, KeyCode::Enter) {
            Act::Save { name, host } => assert_eq!((name.as_str(), host.user.as_str(), host.host.as_str(), host.port, host.dir.as_str()), ("build", "ci", "build.example", 2200, "~/work")),
            other => panic!("{other:?}"),
        }
        // What cannot be a host is said, and the typing stays.
        press(&mut v, KeyCode::Char('a'));
        typed(&mut v, "x host relative");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert!(v.typing.is_some() && v.said.contains("full path"), "{}", v.said);
        press(&mut v, KeyCode::Esc);

        // Changing one starts from what it is, and keeps what the window does not show.
        v.sel = 1;
        press(&mut v, KeyCode::Char('e'));
        assert_eq!(v.typing.as_deref(), Some("devbox alex@10.0.0.5:2222 /srv/app"));
        for _ in 0.."/srv/app".len() {
            press(&mut v, KeyCode::Backspace);
        }
        typed(&mut v, "/srv/other");
        match press(&mut v, KeyCode::Enter) {
            Act::Save { name, host } => assert_eq!((name.as_str(), host.dir.as_str(), host.identity.as_str()), ("devbox", "/srv/other", "~/.ssh/dev")),
            other => panic!("{other:?}"),
        }

        // Removing takes x twice in a row, and only what config.toml keeps can be removed.
        v.sel = 1;
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Nothing);
        assert!(v.lines().iter().any(|l| l.contains("press x again to take devbox out")));
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Remove("devbox".into()));
        press(&mut v, KeyCode::Char('x'));
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Nothing);
        assert!(v.said.contains("ssh's own"), "{}", v.said);
        v.moved("devbox:/srv/app");
        v.sel = 1;
        assert_eq!(press(&mut v, KeyCode::Char('x')), Act::Nothing);
        assert!(v.said.contains("come back to this machine first"));
    }

    #[test]
    fn a_page_says_what_working_on_another_machine_means() {
        let mut v = view("/home/me/app");
        press(&mut v, KeyCode::Char('?'));
        assert!(v.about && v.at().is_none());
        let page = v.lines().join("\n");
        assert!(page.starts_with("# What it does"));
        for said in ["Nothing of narsil's is installed there", "# What stays here", "host:/directory", "# Signing in", "docs/ssh.md"] {
            assert!(page.contains(said), "the page says {said:?}");
        }
        assert!(about().iter().all(|l| l.chars().count() <= 98), "the page fits the window without being cut");
        press(&mut v, KeyCode::Down);
        assert_eq!(v.lines()[0], about()[1]);
        press(&mut v, KeyCode::Char('?'));
        assert!(!v.about && v.lines()[0].contains("this machine"));
    }
}
