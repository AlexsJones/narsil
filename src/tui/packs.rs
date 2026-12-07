//! The /packs window: the packs added, what each brings and whether it is in
//! use, and what `narsil pack` does to them: add, update, switch on and off,
//! remove. The work is `pack.rs`'s own, run here off the terminal: what it
//! says is shown as it comes, and what it asks (whether to trust a pack) is
//! asked in the window.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::Paths;
use crate::pack::{self, Ui};

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Do this to the packs, off the screen's own thread: see [`PacksView::start`].
    Run(Job),
}

/// One thing `narsil pack` does.
#[derive(Debug, PartialEq, Clone)]
pub enum Job {
    Add { source: String, rev: Option<String> },
    /// One pack, or every pack.
    Update(Option<String>),
    Remove(String),
    Enable(String, bool),
}

impl Job {
    fn title(&self) -> String {
        match self {
            Job::Add { source, rev: Some(rev) } => format!("adding {source} at {rev}"),
            Job::Add { source, rev: None } => format!("adding {source}"),
            Job::Update(Some(name)) => format!("updating {name}"),
            Job::Update(None) => "updating every pack".into(),
            Job::Remove(name) => format!("removing {name}"),
            Job::Enable(name, true) => format!("switching {name} on"),
            Job::Enable(name, false) => format!("switching {name} off"),
        }
    }
}

/// Do a job, saying and asking through `ui`.
pub async fn run(paths: &Paths, job: Job, ui: &dyn Ui) -> Result<()> {
    match job {
        Job::Add { source, rev } => pack::add(paths, &source, rev.as_deref(), ui).await,
        Job::Update(name) => pack::update(paths, name.as_deref(), None, ui).await,
        Job::Remove(name) => pack::remove(paths, &name, ui).await,
        Job::Enable(name, on) => pack::enable(paths, &name, on, ui).await,
    }
}

/// What a job under way sends to the window.
#[derive(Debug)]
pub enum Said {
    Line(String),
    /// A question, to be answered through the channel `start` gave.
    Ask(String),
    Done(Result<(), String>),
}

/// The window, as a job sees it: what it says is sent on, and what it asks
/// waits for the answer the window gives.
pub struct Chan<F: Fn(Said)> {
    send: F,
    answers: Mutex<Receiver<bool>>,
}

impl<F: Fn(Said)> Chan<F> {
    pub fn new(send: F, answers: Receiver<bool>) -> Chan<F> {
        Chan { send, answers: Mutex::new(answers) }
    }

    /// The job is over: say how it went.
    pub fn done(&self, result: Result<()>) {
        (self.send)(Said::Done(result.map_err(|e| format!("{e:#}"))));
    }
}

impl<F: Fn(Said)> Ui for Chan<F> {
    fn say(&self, text: &str) {
        text.lines().for_each(|l| (self.send)(Said::Line(l.to_string())));
    }
    fn alert(&self, text: &str) {
        text.lines().for_each(|l| (self.send)(Said::Line(format!("! {l}"))));
    }
    fn confirm(&self, question: &str) -> Result<bool> {
        (self.send)(Said::Ask(question.to_string()));
        // The window gone, nobody is there to say yes.
        match self.answers.lock().unwrap_or_else(|e| e.into_inner()).recv() {
            Ok(answer) => Ok(answer),
            Err(_) => bail!("the window was closed before it was answered"),
        }
    }
    fn terminal(&self) -> bool {
        false
    }
}

/// A pack as the window lists it.
struct Row {
    name: String,
    /// "on", "off" or "not in use".
    state: &'static str,
    enabled: bool,
    rev: String,
    source: String,
    follows: String,
    /// What it brings, or why it is not in use.
    about: Vec<String>,
}

/// A job under way, or just over.
struct Work {
    title: String,
    log: Vec<String>,
    /// What is being asked, until it is answered.
    question: Option<String>,
    answer: Sender<bool>,
    done: bool,
}

pub struct PacksView {
    paths: Paths,
    rows: Vec<Row>,
    pub sel: usize,
    /// The pack being added, as typed: where it is cloned from, and perhaps a branch or tag.
    typing: Option<String>,
    /// A pack `x` was pressed on once: pressing it again removes it.
    removing: Option<String>,
    work: Option<Work>,
    /// Which job this window is on: what an earlier one says is not this one's.
    pub run: u64,
}

/// How wide a line of what a job says may be: the window is no wider, and cuts what is.
const WIDTH: usize = 96;

/// A line a job said, broken at spaces where it is too long for the window: the end of a
/// failure is the part that says why. What follows the break is set in under it.
fn wrap(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut now = String::new();
    for word in line.split_inclusive(' ') {
        if now.chars().count() + word.trim_end().chars().count() > WIDTH && !now.trim().is_empty() {
            out.push(now.trim_end().to_string());
            now = "    ".to_string();
        }
        now.push_str(word);
    }
    out.push(now.trim_end().to_string());
    // A word too long for a line of its own (a path) is broken where the line ends.
    out.into_iter()
        .flat_map(|l| {
            let chars: Vec<char> = l.chars().collect();
            let mut parts: Vec<String> = chars.chunks(WIDTH).map(|c| c.iter().collect()).collect();
            parts.iter_mut().skip(1).for_each(|p| p.insert_str(0, "    "));
            if parts.is_empty() { vec![String::new()] } else { parts }
        })
        .collect()
}

fn rows(paths: &Paths) -> Vec<Row> {
    pack::scan(paths)
        .into_iter()
        .map(|l| {
            let about = match &l.pack {
                Ok(p) => {
                    let mut about = Vec::new();
                    if !p.description.is_empty() {
                        about.push(p.description.clone());
                    }
                    about.extend(p.servers.iter().map(|(name, _)| format!("server   {name}")));
                    about.extend(p.commands.iter().map(|c| format!("command  {} {}", c.name, c.args).trim_end().to_string()));
                    about.extend(p.context.iter().map(|(f, text)| format!("context  {f}  (about {} tokens on every call)", text.len() / 4)));
                    about
                }
                Err(why) => vec![format!("! {why}")],
            };
            Row {
                state: if !l.entry.enabled { "off" } else if l.pack.is_ok() { "on" } else { "not in use" },
                enabled: l.entry.enabled,
                rev: l.entry.rev.chars().take(10).collect(),
                source: l.entry.source,
                follows: l.entry.follows,
                name: l.name,
                about,
            }
        })
        .collect()
}

impl PacksView {
    pub fn new(paths: Paths) -> PacksView {
        let rows = rows(&paths);
        PacksView { paths, rows, sel: 0, typing: None, removing: None, work: None, run: 0 }
    }

    fn selected(&self) -> Option<&Row> {
        self.rows.get(self.sel)
    }

    pub fn title(&self) -> String {
        match &self.work {
            Some(w) => format!("packs · {}", w.title),
            None => "packs".to_string(),
        }
    }

    pub fn hint(&self) -> &'static str {
        match (&self.work, &self.typing, self.selected()) {
            (Some(w), _, _) if w.question.is_some() => "y trust it · n do not",
            (Some(w), _, _) if w.done => "enter back to the packs · esc close",
            (Some(_), _, _) => "working…",
            (None, Some(_), _) => "enter add · esc leave it",
            (None, None, None) => "enter add a pack · esc close",
            (None, None, Some(_)) => "space on/off · u update · U update all · x remove · a add · r read again · esc close",
        }
    }

    /// The line selected. None while a job's lines are shown: their end is kept in sight.
    pub fn at(&self) -> Option<usize> {
        match &self.work {
            Some(_) => None,
            None => Some(self.sel),
        }
    }

    pub fn lines(&self) -> Vec<String> {
        if let Some(w) = &self.work {
            let mut lines = w.log.clone();
            if let Some(q) = &w.question {
                lines.push(String::new());
                lines.push(format!("? {q}  (y/n)"));
            } else if !w.done {
                lines.push("~ …".to_string());
            }
            return lines;
        }
        let width = self.rows.iter().map(|r| r.name.chars().count()).max().unwrap_or(0);
        let mut lines: Vec<String> = self
            .rows
            .iter()
            .map(|r| {
                let mark = match r.state {
                    "on" => "●",
                    "off" => "○",
                    _ => "!",
                };
                let follows = if r.follows.is_empty() { String::new() } else { format!("  (follows {})", r.follows) };
                format!("{mark} {:<width$}  {:<10}  {}  {}{follows}", r.name, r.state, r.rev, r.source)
            })
            .collect();
        lines.push(match &self.typing {
            Some(text) => format!("+ {text}▏"),
            None => "+ add a pack".to_string(),
        });
        let mut notes = Vec::new();
        if self.typing.is_some() {
            notes.push("~ where to clone it from, then a branch or tag if not the default:".to_string());
            notes.push("~   acme/narsil-acme  ·  git@git.acme.internal:tools/narsil-pack.git v1.2  ·  ~/code/my-pack".to_string());
            notes.push("~ what it will run is shown, and nothing is kept until you say yes".to_string());
        } else if self.rows.is_empty() {
            notes.push("~ no packs yet: enter, then where to clone one from (owner/repo, a git url, a path)".to_string());
        } else if let Some(r) = self.selected() {
            notes.extend(r.about.iter().map(|l| if l.starts_with('!') { l.clone() } else { format!("~ {l}") }));
        }
        if let Some(name) = &self.removing {
            notes.push(format!("press x again to remove {name}, with its clone and its sign-ins"));
        }
        if !notes.is_empty() {
            lines.push(String::new());
            lines.extend(notes);
        }
        lines
    }

    /// Begin a job: the window shows what it says from here on. Returns which job it is,
    /// and where the job waits for the answers to what it asks.
    pub fn start(&mut self, job: &Job) -> (u64, Receiver<bool>) {
        let (answer, answers) = channel();
        self.run += 1;
        self.work = Some(Work { title: job.title(), log: Vec::new(), question: None, answer, done: false });
        self.removing = None;
        (self.run, answers)
    }

    /// What the job under way said.
    pub fn got(&mut self, said: Said) {
        let Some(w) = &mut self.work else { return };
        match said {
            Said::Line(l) => w.log.extend(wrap(&l)),
            Said::Ask(q) => w.question = Some(q),
            Said::Done(result) => {
                w.done = true;
                w.question = None;
                w.log.push(String::new());
                match result {
                    Ok(()) => w.log.push("● done. Commands a pack adds or takes away show here when narsil is next started.".to_string()),
                    Err(e) => w.log.extend(wrap(&format!("! {e}"))),
                }
                self.rows = rows(&self.paths);
                self.sel = self.sel.min(self.rows.len());
            }
        }
    }

    pub fn key(&mut self, key: KeyEvent) -> Act {
        let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(w) = &mut self.work {
            if w.question.is_some() {
                // Only a plain yes is one: anything that could be a slip is a no.
                let yes = matches!(key.code, KeyCode::Char('y' | 'Y'));
                let no = ctrl_c || matches!(key.code, KeyCode::Char('n' | 'N') | KeyCode::Esc);
                if yes || no {
                    let asked = w.question.take().unwrap_or_default();
                    w.log.push(format!("? {asked}  {}", if yes { "yes" } else { "no" }));
                    let _ = w.answer.send(yes);
                }
                return Act::Nothing;
            }
            if !w.done {
                // A clone, a build: left to finish, so nothing is half done behind a closed window.
                return Act::Nothing;
            }
            return match key.code {
                KeyCode::Esc => Act::Close,
                _ if ctrl_c => Act::Close,
                KeyCode::Enter | KeyCode::Char(' ' | 'q') | KeyCode::Backspace => {
                    self.work = None;
                    Act::Nothing
                }
                _ => Act::Nothing,
            };
        }
        if ctrl_c {
            return Act::Close;
        }
        if let Some(text) = &mut self.typing {
            match key.code {
                KeyCode::Esc => self.typing = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => text.push(c),
                KeyCode::Enter => {
                    let mut words = text.split_whitespace().map(str::to_string);
                    let (source, rev) = (words.next(), words.next());
                    self.typing = None;
                    if let Some(source) = source {
                        return Act::Run(Job::Add { source, rev });
                    }
                }
                _ => {}
            }
            return Act::Nothing;
        }
        let removing = self.removing.take();
        let name = self.selected().map(|r| r.name.clone());
        match (key.code, name) {
            (KeyCode::Esc | KeyCode::Char('q'), _) => return Act::Close,
            (KeyCode::Up | KeyCode::Char('k'), _) => self.sel = self.sel.saturating_sub(1),
            (KeyCode::Down | KeyCode::Char('j'), _) => self.sel = (self.sel + 1).min(self.rows.len()),
            (KeyCode::Char('a'), _) | (KeyCode::Enter, None) => {
                self.sel = self.rows.len();
                self.typing = Some(String::new());
            }
            (KeyCode::Char('r'), _) => {
                self.rows = rows(&self.paths);
                self.sel = self.sel.min(self.rows.len());
            }
            (KeyCode::Char('U'), _) if !self.rows.is_empty() => return Act::Run(Job::Update(None)),
            (KeyCode::Char('u'), Some(name)) => return Act::Run(Job::Update(Some(name))),
            (KeyCode::Char(' ') | KeyCode::Enter, Some(name)) => {
                let on = !self.selected().is_some_and(|r| r.enabled);
                return Act::Run(Job::Enable(name, on));
            }
            (KeyCode::Char('x'), Some(name)) => {
                if removing.as_deref() == Some(name.as_str()) {
                    return Act::Run(Job::Remove(name));
                }
                self.removing = Some(name);
            }
            _ => {}
        }
        Act::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn view() -> PacksView {
        let dir = std::env::temp_dir().join(format!("narsil-packs-view-{}-{:?}", std::process::id(), std::thread::current().id()));
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        let mut v = PacksView::new(paths);
        let row = |name: &str, state: &'static str| Row {
            name: name.into(),
            state,
            enabled: state != "off",
            rev: "0123456789".into(),
            source: format!("acme/{name}"),
            follows: String::new(),
            about: vec![format!("command  /{name}")],
        };
        v.rows = vec![row("acme", "on"), row("beta", "off")];
        v
    }

    #[test]
    fn the_packs_are_listed_with_what_the_one_selected_brings() {
        let mut v = view();
        let lines = v.lines();
        assert_eq!(lines[0], "● acme  on          0123456789  acme/acme");
        assert_eq!(lines[1], "○ beta  off         0123456789  acme/beta");
        assert_eq!(lines[2], "+ add a pack");
        assert!(lines.contains(&"~ command  /acme".to_string()), "{lines:?}");
        v.key(key(KeyCode::Down));
        assert!(v.lines().contains(&"~ command  /beta".to_string()));
    }

    #[test]
    fn keys_ask_for_what_narsil_pack_does() {
        let mut v = view();
        assert_eq!(v.key(key(KeyCode::Char(' '))), Act::Run(Job::Enable("acme".into(), false)), "one that is on is switched off");
        assert_eq!(v.key(key(KeyCode::Char('u'))), Act::Run(Job::Update(Some("acme".into()))));
        assert_eq!(v.key(key(KeyCode::Char('U'))), Act::Run(Job::Update(None)));
        v.key(key(KeyCode::Down));
        assert_eq!(v.key(key(KeyCode::Char(' '))), Act::Run(Job::Enable("beta".into(), true)));
        // Removing takes x twice, on the same pack.
        assert_eq!(v.key(key(KeyCode::Char('x'))), Act::Nothing);
        assert!(v.lines().iter().any(|l| l.contains("press x again to remove beta")));
        v.key(key(KeyCode::Up));
        assert_eq!(v.key(key(KeyCode::Char('x'))), Act::Nothing, "another pack is asked about afresh");
        assert_eq!(v.key(key(KeyCode::Char('x'))), Act::Run(Job::Remove("acme".into())));
    }

    #[test]
    fn a_pack_is_added_by_typing_where_it_is() {
        let mut v = view();
        v.key(key(KeyCode::Char('a')));
        for c in "acme/tools v1.2".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        assert!(v.lines().contains(&"+ acme/tools v1.2▏".to_string()));
        assert_eq!(v.key(key(KeyCode::Enter)), Act::Run(Job::Add { source: "acme/tools".into(), rev: Some("v1.2".into()) }));
        v.key(key(KeyCode::Char('a')));
        assert_eq!(v.key(key(KeyCode::Enter)), Act::Nothing, "nothing typed is nothing to add");
    }

    #[test]
    fn a_job_says_what_it_does_and_asks_in_the_window() {
        let mut v = view();
        let job = Job::Add { source: "acme/tools".into(), rev: None };
        let (run, answers) = v.start(&job);
        assert_eq!((run, v.title().as_str()), (1, "packs · adding acme/tools"));
        v.got(Said::Line("cloning git@github.com:acme/tools.git".into()));
        assert_eq!(v.key(key(KeyCode::Esc)), Act::Nothing, "it is left to finish");
        v.got(Said::Ask("Trust it?".into()));
        assert_eq!(v.lines().last().unwrap(), "? Trust it?  (y/n)");
        assert_eq!(v.hint(), "y trust it · n do not");
        // Enter is not a yes.
        v.key(key(KeyCode::Enter));
        assert!(answers.try_recv().is_err());
        v.key(key(KeyCode::Char('y')));
        assert_eq!(answers.try_recv(), Ok(true));
        assert!(v.lines().contains(&"? Trust it?  yes".to_string()));
        v.got(Said::Done(Err("the tools pack's build failed".into())));
        assert_eq!(v.lines().last().unwrap(), "! the tools pack's build failed");
        v.key(key(KeyCode::Enter));
        assert_eq!(v.title(), "packs", "back at the packs");

        // Esc at the question is a no.
        let (run, answers) = v.start(&Job::Update(None));
        assert_eq!(run, 2);
        v.got(Said::Ask("Trust this version?".into()));
        v.key(key(KeyCode::Esc));
        assert_eq!(answers.try_recv(), Ok(false));
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .expect("running git");
        assert!(out.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr));
    }

    /// A pack's repository under `base`, whose build runs `build`.
    fn repository(base: &std::path::Path, name: &str, build: &str) -> String {
        let src = base.join(format!("{name}-src"));
        std::fs::create_dir_all(&src).unwrap();
        let manifest = format!(
            "name = \"{name}\"\ndescription = \"{name}'s own\"\n[build]\ncommand = [\"sh\", \"-c\", \"{build}\"]\n[mcp.servers.inv]\ncommand = \"/bin/cat\"\n[[commands]]\nname = \"/{name}\"\ntool = \"t\"\n"
        );
        std::fs::write(src.join("pack.toml"), manifest).unwrap();
        git(&src, &["init", "--quiet", "-b", "main"]);
        git(&src, &["add", "."]);
        git(&src, &["commit", "--quiet", "-m", "first"]);
        src.to_string_lossy().into_owned()
    }

    /// Do a job as the window has it done, answering what it asks with `answer`, and
    /// show the window all it said. Returns what was said, a line to each.
    async fn job(v: &mut PacksView, job: Job, answer: bool) -> Vec<String> {
        let (_, answers) = v.start(&job);
        let said = Mutex::new(Vec::new());
        let ui = Chan::new(|s| said.lock().unwrap().push(s), answers);
        // The answer is there before it is asked for: the job does not wait.
        v.work.as_ref().unwrap().answer.send(answer).unwrap();
        let result = run(&v.paths, job, &ui).await;
        ui.done(result);
        let said = said.into_inner().unwrap();
        let lines = said.iter().map(|s| format!("{s:?}")).collect();
        said.into_iter().for_each(|s| v.got(s));
        lines
    }

    #[tokio::test]
    async fn packs_are_added_switched_updated_and_removed_from_the_window() {
        let mut v = view();
        v.rows.clear();
        let base = v.paths.config_dir.parent().unwrap().to_path_buf();
        let _ = std::fs::remove_dir_all(&base);
        let clone = v.paths.data_dir.join("packs/acme");
        let acme = repository(&base, "acme", "echo built > built");

        // Not trusted, it is not kept.
        let said = job(&mut v, Job::Add { source: acme.clone(), rev: None }, false).await;
        assert!(said.iter().any(|l| l.contains("Ask(") && l.contains("Trust it?")), "{said:?}");
        assert!(said.iter().any(|l| l.contains("MCP server:") && l.contains("acme-inv")), "what it will run is shown first: {said:?}");
        assert!(said.last().unwrap().contains("not added"), "{said:?}");
        assert!(v.rows.is_empty() && !clone.exists());

        // Trusted, it is built and listed, with what it brings.
        let said = job(&mut v, Job::Add { source: acme.clone(), rev: None }, true).await;
        assert!(said.last().unwrap().contains("Done(Ok"), "{said:?}");
        assert!(said.iter().any(|l| l.contains("building: sh -c")), "{said:?}");
        assert!(clone.join("built").exists());
        assert!(v.lines().last().unwrap().starts_with("● done"), "{:?}", v.lines());
        v.key(key(KeyCode::Enter));
        let lines = v.lines();
        assert!(lines[0].starts_with("● acme  on") && lines.contains(&"~ command  /acme".to_string()) && lines.contains(&"~ acme's own".to_string()), "{lines:?}");

        // Space switches it off and on again.
        let Act::Run(off) = v.key(key(KeyCode::Char(' '))) else { panic!() };
        job(&mut v, off, true).await;
        v.key(key(KeyCode::Enter));
        assert!(v.lines()[0].starts_with("○ acme  off"), "{:?}", v.lines());
        let Act::Run(on) = v.key(key(KeyCode::Char(' '))) else { panic!() };
        assert_eq!(on, Job::Enable("acme".into(), true));
        job(&mut v, on, true).await;
        v.key(key(KeyCode::Enter));

        // An update that is not trusted leaves it where it was; trusted, it moves.
        let before = v.rows[0].rev.clone();
        std::fs::write(std::path::Path::new(&acme).join("more"), "more\n").unwrap();
        git(std::path::Path::new(&acme), &["add", "."]);
        git(std::path::Path::new(&acme), &["commit", "--quiet", "-m", "more of it"]);
        let said = job(&mut v, Job::Update(Some("acme".into())), false).await;
        assert!(said.iter().any(|l| l.contains("more of it")) && said.iter().any(|l| l.contains("left at")), "{said:?}");
        assert_eq!(v.rows[0].rev, before);
        assert!(!clone.join("more").exists(), "the clone did not move to what was not trusted");
        job(&mut v, Job::Update(None), true).await;
        assert_ne!(v.rows[0].rev, before);
        assert!(clone.join("more").exists());
        v.key(key(KeyCode::Enter));

        // A build that fails says what it wrote, and nothing of the pack is kept.
        let beta = repository(&base, "beta", "echo no compiler here; exit 3");
        let said = job(&mut v, Job::Add { source: beta, rev: None }, true).await;
        assert!(said.iter().any(|l| l.contains("no compiler here")), "{said:?}");
        assert!(said.last().unwrap().contains("build failed"), "{said:?}");
        assert!(v.lines().last().unwrap().starts_with("! the beta pack's build failed"), "{:?}", v.lines());
        v.key(key(KeyCode::Enter));
        assert_eq!(v.rows.len(), 1);

        // x, twice, removes it.
        v.sel = 0;
        v.key(key(KeyCode::Char('x')));
        let Act::Run(gone) = v.key(key(KeyCode::Char('x'))) else { panic!() };
        job(&mut v, gone, true).await;
        v.key(key(KeyCode::Enter));
        assert!(v.rows.is_empty() && !clone.exists());
        assert!(v.lines().iter().any(|l| l.contains("no packs yet")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_long_line_is_broken_and_not_cut() {
        assert_eq!(wrap("  src/pack.rs | 5 +++--"), vec!["  src/pack.rs | 5 +++--"], "one that fits is left as it is");
        assert_eq!(wrap(""), vec![""]);
        let long = format!("! git clone failed: {} does not appear to be a git repository", "/a/long/path".repeat(8));
        let lines = wrap(&long);
        assert!(lines.len() > 1 && lines.iter().all(|l| l.chars().count() <= WIDTH + 4), "{lines:?}");
        assert!(lines.last().unwrap().starts_with("    ") && lines.last().unwrap().ends_with("a git repository"), "{lines:?}");
        let whole = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        assert_eq!(whole(&lines.concat()), whole(&long), "nothing is lost, a path longer than a line included");
    }

    #[test]
    fn a_job_the_window_has_moved_on_from_is_another_run() {
        let mut v = view();
        let (first, _) = v.start(&Job::Update(None));
        v.got(Said::Done(Ok(())));
        v.key(key(KeyCode::Enter));
        let (second, _) = v.start(&Job::Update(Some("acme".into())));
        assert_ne!(first, second);
        assert_eq!(v.lines(), vec!["~ …"], "nothing of the first is shown in the second");
        assert_eq!(v.at(), None, "a job's lines are followed, with none selected");
    }

    #[test]
    fn what_a_job_asks_waits_for_the_window() {
        let (tx, rx) = channel();
        let said = Mutex::new(Vec::new());
        let ui = Chan::new(|s| said.lock().unwrap().push(format!("{s:?}")), rx);
        ui.say("one\ntwo");
        tx.send(true).unwrap();
        assert!(ui.confirm("Trust it?").unwrap());
        drop(tx);
        assert!(ui.confirm("Trust it?").is_err(), "with the window gone nobody said yes");
        assert_eq!(said.lock().unwrap()[..3], ["Line(\"one\")", "Line(\"two\")", "Ask(\"Trust it?\")"]);
        assert!(!ui.terminal());
    }
}
