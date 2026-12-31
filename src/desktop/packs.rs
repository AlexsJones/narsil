//! The packs in the window: the sheets of `/packs`, and what `narsil pack`
//! does to them: add, update, move to a branch or tag, switch on and off,
//! remove. The work is `pack.rs`'s own. What takes a while or asks something
//! (a clone, a build, whether to trust what a pack will run) is a job: it goes
//! on off the screen's thread, and a sheet shows what it says as it says it
//! and has the buttons that answer it. Closing the sheet stops nothing:
//! `/packs` comes back to a job that is under way.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};

use super::Desk;
use super::sheets::{list, offered, sections, sheet as made, text};
use crate::config::Paths;
use crate::pack::{self, Loaded};
use crate::tui::packs::{Chan, Said};

/// One thing done to the packs that is waited for.
#[derive(Debug, PartialEq, Clone)]
enum Job {
    Add { source: String, rev: Option<String> },
    /// One pack, or every pack.
    Update(Option<String>),
    /// One pack, to a branch or tag it goes by from then on. Empty: the default branch.
    Follow { name: String, rev: String },
}

impl Job {
    fn title(&self) -> String {
        match self {
            Job::Add { source, rev: None } => format!("Adding {source}"),
            Job::Add { source, rev: Some(rev) } => format!("Adding {source} at {rev}"),
            Job::Update(None) => "Updating every pack".into(),
            Job::Update(Some(name)) => format!("Updating {name}"),
            Job::Follow { name, rev } if rev.is_empty() => format!("Moving {name} to its default branch"),
            Job::Follow { name, rev } => format!("Moving {name} to {rev}"),
        }
    }
}

/// A job under way, or the last one: what it has said, and what it is asking.
struct Work {
    title: String,
    log: Vec<String>,
    question: Option<String>,
    answer: Sender<bool>,
    /// How it ended, once it has.
    done: Option<Result<(), String>>,
}

type Stamp = [Option<(std::time::SystemTime, u64)>; 2];

/// What the window keeps of the packs.
#[derive(Default)]
pub(super) struct Packs {
    work: Mutex<Option<Work>>,
    /// The packs whose commands are offered, by when their files were written.
    taken: Mutex<Option<Stamp>>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Packs {
    /// Offer the commands of the packs in use beside narsil's own, if the packs have
    /// changed since that was last done, whoever changed them. Whether they had.
    pub(super) fn take_up(&self, paths: &Paths) -> bool {
        let mut taken = held(&self.taken);
        let now = pack::stamp(paths);
        if *taken == Some(now) {
            return false;
        }
        let packs = pack::load(paths);
        crate::tui::complete::add_packs(&packs);
        crate::tui::quick::add_packs(&packs);
        *taken = Some(now);
        true
    }

    /// Begin a job, and give where it waits for the answers to what it asks. One at a time.
    fn begin(&self, job: &Job) -> Result<Receiver<bool>> {
        let mut work = held(&self.work);
        if let Some(w) = work.as_ref().filter(|w| w.done.is_none()) {
            bail!("{} is not finished yet: /packs shows it", w.title.to_lowercase());
        }
        let (answer, answers) = channel();
        *work = Some(Work { title: job.title(), log: Vec::new(), question: None, answer, done: None });
        Ok(answers)
    }

    fn got(&self, said: Said) {
        if let Some(w) = held(&self.work).as_mut() {
            match said {
                Said::Line(line) => w.log.push(line),
                Said::Ask(question) => w.question = Some(question),
                Said::Done(result) => {
                    w.question = None;
                    w.done = Some(result);
                }
            }
        }
    }

    fn answer(&self, yes: bool) -> Result<()> {
        let mut work = held(&self.work);
        // A second click on the button, or one on a sheet that is behind the times.
        let w = work.as_mut().ok_or_else(|| anyhow!("nothing is being asked about a pack"))?;
        let question = w.question.take().ok_or_else(|| anyhow!("nothing is being asked about a pack"))?;
        w.log.push(format!("{question} {}", if yes { "Yes." } else { "No." }));
        let _ = w.answer.send(yes);
        Ok(())
    }

    fn working(&self) -> bool {
        held(&self.work).as_ref().is_some_and(|w| w.done.is_none())
    }

    /// The job as a sheet.
    fn job_sheet(&self) -> Option<Value> {
        let work = held(&self.work);
        let w = work.as_ref()?;
        let mut blocks = Vec::new();
        if !w.log.is_empty() {
            blocks.push(text("", crate::secrets::kept(&w.log.join("\n")), true));
        }
        match (&w.question, &w.done) {
            (Some(question), _) => blocks.push(json!({ "type": "question", "text": question, "items": [
                { "label": "Do not trust it", "run": "//pack answer no" },
                { "label": "Trust it", "run": "//pack answer yes", "yes": true },
            ] })),
            (None, None) => blocks.push(json!({ "type": "working", "text": "Working. This goes on if the sheet is closed." })),
            (None, Some(ended)) => {
                if let Err(why) = ended {
                    blocks.push(text("It was not done", crate::secrets::kept(why), false));
                }
                blocks.push(json!({ "type": "acts", "items": [{ "label": "All packs", "run": "/packs" }] }));
            }
        }
        Some(made("packs-job", &w.title, blocks))
    }

    /// What to tell the window of the job as it now stands.
    fn news(&self) -> Value {
        let work = held(&self.work);
        let Some(w) = work.as_ref() else { return json!({}) };
        let word = match (&w.question, &w.done) {
            (Some(_), _) => Some(format!("{}: it is waiting to be trusted, in /packs", w.title)),
            (_, Some(Ok(()))) => Some(format!("{}: done", w.title)),
            (_, Some(Err(why))) => Some(format!("{}: {why}", w.title)),
            _ => None,
        };
        json!({ "word": word, "good": !matches!(w.done, Some(Err(_))) })
    }
}

/// The commands there are now, for a window that was told of others.
pub(super) fn commands() -> Value {
    json!({ "commands": offered(), "sections": sections() })
}

fn state(l: &Loaded) -> &'static str {
    match (l.entry.enabled, &l.pack) {
        (false, _) => "off",
        (true, Ok(_)) => "on",
        (true, Err(_)) => "not in use",
    }
}

fn rev(l: &Loaded) -> String {
    let at: String = l.entry.rev.chars().take(10).collect();
    if l.entry.follows.is_empty() { at } else { format!("{at} ({})", l.entry.follows) }
}

fn switch(l: &Loaded) -> Value {
    let (label, to) = if l.entry.enabled { ("Switch off", "off") } else { ("Switch on", "on") };
    json!({ "label": label, "run": format!("//pack {to} {}", l.name) })
}

/// A form's field: what it is called when sent, what it asks for, and what stands in it.
fn field(name: &str, label: &str, placeholder: &str, value: &str) -> Value {
    json!({ "name": name, "label": label, "placeholder": placeholder, "value": value })
}

/// Every pack, and the way to add one; or the job under way, while there is one.
pub(super) fn sheet(desk: &Desk) -> Value {
    if desk.packs.working()
        && let Some(job) = desk.packs.job_sheet()
    {
        return job;
    }
    listed(&pack::scan(&desk.paths))
}

fn listed(packs: &[Loaded]) -> Value {
    let items: Vec<Value> = packs
        .iter()
        .map(|l| {
            let mut about = Vec::new();
            match &l.pack {
                Ok(p) => {
                    if !p.description.is_empty() {
                        about.push(p.description.clone());
                    }
                    let commands: Vec<&str> = p.commands.iter().map(|c| c.name.as_str()).collect();
                    if !commands.is_empty() {
                        about.push(commands.join("  "));
                    }
                }
                Err(why) => about.push(why.clone()),
            }
            about.push(format!("{} at {}", l.entry.source, rev(l)));
            json!({
                "title": l.name,
                "sub": about.join("\n"),
                "badge": state(l),
                "on": l.entry.enabled,
                "bad": l.entry.enabled && l.pack.is_err(),
                "run": format!("//pack show {}", l.name),
                "actions": [switch(l), { "label": "Update", "run": format!("//pack update {}", l.name) }],
            })
        })
        .collect();
    let mut blocks = Vec::new();
    if items.is_empty() {
        blocks.push(text("", "No packs yet. A pack adds your organisation's own tools, slash commands and context to narsil, from a git repository.", false));
    } else {
        blocks.push(list("", items));
        blocks.push(json!({ "type": "acts", "items": [{ "label": "Update all", "run": "//pack update" }] }));
    }
    blocks.push(json!({
        "type": "form",
        "title": "Add a pack",
        "fields": [
            field("source", "Repository", "owner/repo, a git url, or a directory", ""),
            field("rev", "Branch or tag", "the default branch", ""),
        ],
        "need": "source",
        "label": "Add…",
        "run": "//pack add",
        "caption": "What it will run on this machine is shown first, and nothing is kept until you say you trust it.",
    }));
    let mut sheet = made("packs", "Packs", blocks);
    sheet["sheet"]["again"] = json!("/packs");
    sheet
}

/// One pack: what it brings, where it is from, and all that can be done to it.
fn shown(l: &Loaded) -> Value {
    let mut blocks = Vec::new();
    match &l.pack {
        Ok(p) => {
            if !p.description.is_empty() {
                blocks.push(text("", p.description.clone(), false));
            }
            let commands: Vec<Value> = p
                .commands
                .iter()
                .map(|c| {
                    let mut item = json!({ "title": format!("{} {}", c.name, c.args).trim_end(), "sub": c.does });
                    // One that has to be told something is written into the message to be finished;
                    // the others run at a click. One that is off is in no use to click.
                    if l.entry.enabled {
                        if c.args.starts_with('<') {
                            item["insert"] = json!(format!("{} ", c.name));
                        } else {
                            item["run"] = json!(c.name);
                        }
                    }
                    item
                })
                .collect();
            if !commands.is_empty() {
                blocks.push(list("Commands", commands));
            }
            let mut brings: Vec<Value> = p.servers.iter().map(|(name, s)| json!({ "title": name, "badge": "MCP server", "sub": if s.url.is_empty() { format!("{} {}", s.command, s.args.join(" ")).trim_end().to_string() } else { s.url.clone() } })).collect();
            brings.extend(p.context.iter().map(|(file, words)| json!({ "title": file, "badge": "context", "sub": format!("about {} tokens on every call", words.len() / 4) })));
            if !brings.is_empty() {
                blocks.push(list("Brings", brings));
            }
        }
        Err(why) => blocks.push(text("Not in use", why.clone(), false)),
    }
    blocks.push(json!({
        "type": "form",
        "title": "Goes by",
        "fields": [field("rev", "Branch or tag", "the default branch", &l.entry.follows)],
        "label": "Move…",
        "run": format!("//pack follow {}", l.name),
        "caption": "What changes is shown first, and the pack stays where it is until you say you trust it.",
    }));
    blocks.push(json!({ "type": "acts", "items": [
        switch(l),
        { "label": "Update", "run": format!("//pack update {}", l.name) },
        { "label": "Remove…", "run": format!("//pack remove {}", l.name), "danger": true },
    ] }));
    let mut sheet = made(&format!("pack-of {}", l.name), &l.name, blocks);
    sheet["sheet"]["hint"] = json!(format!("{} · {} at {}", state(l), l.entry.source, rev(l)));
    sheet["sheet"]["deeper"] = json!(true);
    sheet["sheet"]["again"] = json!(format!("//pack show {}", l.name));
    sheet
}

/// What a form sent: the words of its fields, by their names.
fn sent(arg: &str) -> Result<impl Fn(&str) -> String> {
    let fields: Value = serde_json::from_str(arg)?;
    Ok(move |name: &str| fields[name].as_str().unwrap_or("").trim().to_string())
}

/// The job a click asks for, if it is one.
fn job(verb: &str, arg: &str) -> Result<Option<Job>> {
    Ok(Some(match verb {
        "add" => {
            let word = sent(arg)?;
            let (source, rev) = (word("source"), word("rev"));
            if source.is_empty() {
                bail!("say where the pack is cloned from: owner/repo, a git url, or a directory");
            }
            Job::Add { source, rev: Some(rev).filter(|r| !r.is_empty()) }
        }
        "update" => Job::Update(Some(arg.to_string()).filter(|n| !n.is_empty())),
        "follow" => {
            let (name, fields) = arg.split_once(' ').ok_or_else(|| anyhow!("which pack is not said"))?;
            Job::Follow { name: name.to_string(), rev: sent(fields)?("rev") }
        }
        _ => return Ok(None),
    }))
}

async fn work(paths: &Paths, job: Job, ui: &dyn pack::Ui) -> Result<()> {
    match job {
        Job::Add { source, rev } => pack::add(paths, &source, rev.as_deref(), ui).await,
        Job::Update(name) => pack::update(paths, name.as_deref(), None, ui).await,
        Job::Follow { name, rev } => pack::update(paths, Some(&name), Some(&rev), ui).await,
    }
}

/// Begin a job, and show it.
fn start(desk: &Desk, app: &AppHandle, job: Job) -> Result<Value> {
    let answers = desk.packs.begin(&job)?;
    let (packs, paths, app) = (desk.packs.clone(), desk.paths.clone(), app.clone());
    // git and a pack's build wait on the network and the disk, and the pack code is not
    // written to be moved between threads: it gets one of its own.
    tokio::task::spawn_blocking(move || {
        let ui = {
            let (packs, paths) = (packs.clone(), paths.clone());
            Chan::new(move |said| tell(&packs, &paths, &app, said), answers)
        };
        let result = tokio::runtime::Handle::current().block_on(work(&paths, job, &ui));
        ui.done(result);
    });
    Ok(desk.packs.job_sheet().unwrap_or_default())
}

/// Keep what a job said, and have the window read it.
fn tell(packs: &Arc<Packs>, paths: &Paths, app: &AppHandle, said: Said) {
    let over = matches!(said, Said::Done(_));
    if over {
        packs.take_up(paths);
    }
    packs.got(said);
    let mut news = packs.news();
    if over {
        news["offered"] = commands();
    }
    let _ = app.emit("narsil:packs", news);
}

fn find(desk: &Desk, name: &str) -> Result<Loaded> {
    pack::scan(&desk.paths).into_iter().find(|l| l.name == name).ok_or_else(|| anyhow!("there is no pack called {name}"))
}

/// A thing done at once, that asks nothing: switching a pack, or removing it.
async fn at_once(desk: &Desk, name: &str, on: Option<bool>) -> Result<()> {
    if desk.packs.working() {
        bail!("a pack is being added or updated: /packs shows it");
    }
    let (paths, name) = (desk.paths.clone(), name.to_string());
    tokio::task::spawn_blocking(move || {
        // Nothing it says is news here: the sheet shows how the pack then stands.
        let ui = Chan::new(|_| {}, channel().1);
        tokio::runtime::Handle::current().block_on(async {
            match on {
                Some(on) => pack::enable(&paths, &name, on, &ui).await,
                None => pack::remove(&paths, &name, &ui).await,
            }
        })
    })
    .await??;
    desk.packs.take_up(&desk.paths);
    Ok(())
}

/// What a click in one of these sheets asked for: `//pack <verb> …`.
pub(super) async fn run(desk: &Desk, app: &AppHandle, asked: &str) -> Result<Value> {
    let (verb, arg) = asked.split_once(' ').map(|(v, a)| (v, a.trim())).unwrap_or((asked, ""));
    if let Some(job) = job(verb, arg)? {
        return start(desk, app, job);
    }
    match verb {
        "job" => Ok(desk.packs.job_sheet().unwrap_or_else(|| sheet(desk))),
        "answer" => {
            desk.packs.answer(arg == "yes")?;
            Ok(desk.packs.job_sheet().unwrap_or_default())
        }
        "show" => Ok(shown(&find(desk, arg)?)),
        "on" | "off" => {
            at_once(desk, arg, Some(verb == "on")).await?;
            let mut said = json!({ "offered": commands(), "flash": format!("{arg} is {verb}") });
            // The sheet it was clicked in is read again, whichever it was.
            said["reread"] = json!(true);
            Ok(said)
        }
        "remove" => match arg.split_once(' ') {
            Some((name, "yes")) => {
                at_once(desk, name, None).await?;
                let mut said = sheet(desk);
                said["offered"] = commands();
                said["flash"] = json!(format!("{name} is removed"));
                Ok(said)
            }
            _ => {
                let l = find(desk, arg)?;
                Ok(json!({ "ask": {
                    "title": format!("Remove {}?", l.name),
                    "text": "Its clone goes from this machine, and what was kept to sign in to its servers. Its tools and commands are no longer there for any session.",
                    "yes": "Remove", "no": "Keep it", "danger": true,
                    "run": format!("//pack remove {} yes", l.name),
                } }))
            }
        },
        _ => bail!("that is not something the window does to a pack"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(name: &str, enabled: bool, pack: Result<pack::Pack, String>) -> Loaded {
        Loaded { name: name.into(), entry: pack::Entry { source: format!("acme/{name}"), rev: "0123456789abcdef".into(), follows: "v1.2".into(), enabled }, pack }
    }

    #[test]
    fn a_pack_that_cannot_be_used_says_why_and_can_still_be_updated_and_removed() {
        let l = loaded("acme", true, Err("its clone is missing".into()));
        let item = listed(std::slice::from_ref(&l))["sheet"]["blocks"][0]["items"][0].clone();
        assert_eq!((item["badge"].as_str(), item["bad"].as_bool()), (Some("not in use"), Some(true)));
        assert_eq!(item["sub"], "its clone is missing\nacme/acme at 0123456789 (v1.2)");
        let page = shown(&l)["sheet"].to_string();
        for does in ["//pack off acme", "//pack update acme", "//pack remove acme", "//pack follow acme"] {
            assert!(page.contains(does), "{does}: {page}");
        }
        assert!(listed(&[])["sheet"]["blocks"].to_string().contains("//pack add"), "with none, the way to the first is there");
    }

    #[test]
    fn a_click_is_the_job_it_says() {
        let rev = |r: &str| Some(r.to_string());
        assert_eq!(job("add", r#"{"source":" acme/tools ","rev":""}"#).unwrap(), Some(Job::Add { source: "acme/tools".into(), rev: None }));
        assert_eq!(job("add", r#"{"source":"~/my pack","rev":"v1"}"#).unwrap(), Some(Job::Add { source: "~/my pack".into(), rev: rev("v1") }));
        assert!(job("add", r#"{"source":"  "}"#).is_err());
        assert_eq!(job("update", "").unwrap(), Some(Job::Update(None)));
        assert_eq!(job("update", "acme").unwrap(), Some(Job::Update(rev("acme"))));
        assert_eq!(job("follow", r#"acme {"rev":""}"#).unwrap(), Some(Job::Follow { name: "acme".into(), rev: String::new() }));
        assert_eq!(job("remove", "acme").unwrap(), None, "that is done at once, and asked about by the window");
    }

    #[test]
    fn a_job_asks_once_and_one_is_done_at_a_time() {
        let packs = Packs::default();
        let answers = packs.begin(&Job::Update(None)).unwrap();
        assert!(packs.begin(&Job::Update(None)).is_err(), "one at a time");
        assert!(packs.answer(true).is_err(), "nothing is asked yet");
        packs.got(Said::Line("  MCP server:    acme-inv".into()));
        packs.got(Said::Ask("Trust this version?".into()));
        let asking = packs.job_sheet().unwrap().to_string();
        assert!(asking.contains("acme-inv") && asking.contains("//pack answer yes") && asking.contains("//pack answer no"), "{asking}");
        packs.answer(false).unwrap();
        assert!(packs.answer(true).is_err(), "a second click is not a second answer");
        assert_eq!((answers.try_recv(), answers.try_recv().is_err()), (Ok(false), true));
        assert!(!packs.job_sheet().unwrap().to_string().contains("//pack answer"));
        packs.got(Said::Done(Err("not updated: acme".into())));
        assert!(!packs.working() && packs.job_sheet().unwrap().to_string().contains("not updated: acme"));
        assert_eq!(packs.news()["good"], false);
        packs.begin(&Job::Update(None)).unwrap();
        assert!(!packs.job_sheet().unwrap().to_string().contains("acme"), "nothing of the last is in the next");
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        let set = ["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"];
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(set).args(args).output().expect("running git");
        assert!(out.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr));
    }

    /// Do a job as the window has it done, with `yes` to what it asks.
    async fn done(packs: &Arc<Packs>, paths: &Paths, job: Job, yes: bool) -> Result<(), String> {
        let answers = packs.begin(&job).unwrap();
        let kept = packs.clone();
        let ui = Chan::new(
            move |said| {
                let asks = matches!(said, Said::Ask(_));
                kept.got(said);
                if asks {
                    kept.answer(yes).unwrap();
                }
            },
            answers,
        );
        ui.done(work(paths, job, &ui).await);
        held(&packs.work).as_ref().unwrap().done.clone().unwrap()
    }

    #[tokio::test]
    async fn a_pack_is_added_moved_and_its_commands_offered_without_opening_the_window_again() {
        let base = std::env::temp_dir().join(format!("narsil-desktop-packs-{}", crate::util::new_id()));
        let paths = Paths { config_dir: base.join("config"), data_dir: base.join("data"), state_dir: base.join("state"), runtime_dir: base.join("run") };
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let manifest = |command: &str| format!("name = \"windowed\"\n[mcp.servers.inv]\ncommand = \"/bin/cat\"\n[[commands]]\nname = \"{command}\"\ntool = \"t\"\n");
        std::fs::write(src.join("pack.toml"), manifest("/windowed-one")).unwrap();
        git(&src, &["init", "--quiet", "-b", "main"]);
        git(&src, &["add", "."]);
        git(&src, &["commit", "--quiet", "-m", "first"]);
        git(&src, &["tag", "v1"]);
        std::fs::write(src.join("pack.toml"), manifest("/windowed-two")).unwrap();
        git(&src, &["commit", "--quiet", "-am", "second"]);

        let packs = Arc::new(Packs::default());
        packs.take_up(&paths);
        let has = |name: &str| offered().iter().any(|c| c["name"] == name);
        let add = Job::Add { source: src.to_string_lossy().into_owned(), rev: None };
        assert!(done(&packs, &paths, add.clone(), false).await.is_err(), "not trusted, it is not kept");
        assert!(pack::scan(&paths).is_empty() && !packs.take_up(&paths));

        done(&packs, &paths, add, true).await.unwrap();
        assert!(packs.take_up(&paths) && has("/windowed-two"));
        assert!(sections().iter().any(|s| s["name"] == "Windowed"));
        assert!(!packs.take_up(&paths), "read again only when something has changed");

        done(&packs, &paths, Job::Follow { name: "windowed".into(), rev: "v1".into() }, true).await.unwrap();
        packs.take_up(&paths);
        assert!(has("/windowed-one") && !has("/windowed-two"));
        assert_eq!(pack::scan(&paths)[0].entry.follows, "v1");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
