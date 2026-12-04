//! narsil's health on this machine: the configuration, the model backends,
//! the daemon and its service, sudo, memory, the vault and the rest, each
//! looked at and said in a line. `narsil doctor` prints the checks; /doctor
//! in the TUI shows them in a window. Nothing here changes anything.

use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::config::{self, Config, Paths};
use crate::store::Store;
use crate::util::{first_line, fmt_tokens};
use crate::{memory, obsidian, provider, service, telemetry, tools, voice};

/// How a check came out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// As it should be.
    Good,
    /// Worth knowing, and nothing to do.
    Note,
    /// Works, but not as well as it could, or not for long.
    Warn,
    /// Something narsil needs is missing or out of reach.
    Bad,
}

/// One thing looked at: what, how it stands, and anything more to say of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub name: String,
    pub level: Level,
    pub text: String,
    pub more: Vec<String>,
}

impl Check {
    fn new(name: &str, level: Level, text: impl Into<String>) -> Check {
        Check { name: name.to_string(), level, text: text.into(), more: Vec::new() }
    }

    fn with(mut self, line: impl Into<String>) -> Check {
        self.more.push(line.into());
        self
    }
}

/// How many checks came out at each level: (good, notes, warnings, bad).
pub fn tally(checks: &[Check]) -> (usize, usize, usize, usize) {
    let count = |level| checks.iter().filter(|c| c.level == level).count();
    (count(Level::Good), count(Level::Note), count(Level::Warn), count(Level::Bad))
}

/// The checks in a sentence, for the head of the window.
pub fn verdict(checks: &[Check]) -> String {
    let (_, _, warn, bad) = tally(checks);
    let s = |n: usize| if n == 1 { "" } else { "s" };
    match (bad, warn) {
        (0, 0) => "all is well".to_string(),
        (0, w) => format!("working, with {w} thing{} to look at", s(w)),
        (b, 0) => format!("{b} problem{}", s(b)),
        (b, w) => format!("{b} problem{}, and {w} more thing{} to look at", s(b), s(w)),
    }
}

/// Look at everything, sending each check as soon as it is known: what can
/// be read at once first, then the model backends, which are asked over the
/// network, all at the same time.
pub async fn run(paths: Paths, out: mpsc::UnboundedSender<Check>) {
    let say = |check: Check| {
        let _ = out.send(check);
    };
    say(Check::new("narsil", Level::Good, format!("version {}", env!("CARGO_PKG_VERSION"))));
    let cfg = match Config::load(&paths) {
        Ok(cfg) => cfg,
        Err(e) => return say(Check::new("config", Level::Bad, format!("{} cannot be read: {e:#}", paths.config_file().display()))),
    };
    say(daemon(&paths).await);
    let (p, c) = (paths.clone(), cfg.clone());
    match tokio::task::spawn_blocking(move || local(&p, &c)).await {
        Ok(checks) => checks.into_iter().for_each(&say),
        Err(e) => say(Check::new("doctor", Level::Bad, format!("the checks did not finish: {e}"))),
    }
    let names: Vec<&String> = cfg.providers.keys().collect();
    if names.is_empty() {
        say(Check::new("provider", Level::Bad, "none is set up: run `narsil setup`"));
    }
    let asked = names.iter().map(|name| backend(&cfg, &paths, name));
    futures_util::future::join_all(asked).await.into_iter().for_each(&say);
}

/// The daemon: whether it runs, and whether it is the same narsil as this one.
async fn daemon(paths: &Paths) -> Check {
    let Some(status) = service::ping(paths).await else {
        return Check::new("daemon", Level::Note, "not running (it starts on demand, or with `narsil start`)");
    };
    let active = status["running"].as_array().map(|a| a.len()).unwrap_or(0);
    let version = status["version"].as_str().unwrap_or("?");
    let text = format!("running, pid {}, version {version}, {active} session(s) active", status["pid"]);
    if version != env!("CARGO_PKG_VERSION") {
        return Check::new("daemon", Level::Warn, text).with(format!(
            "it is not the version this narsil is ({}): `narsil restart`, or /daemonrestart, starts the daemon as this one; \
             sessions and work in flight are kept",
            env!("CARGO_PKG_VERSION")
        ));
    }
    match service::outdated(&status) {
        Some(why) => Check::new("daemon", Level::Warn, text).with(why),
        None => Check::new("daemon", Level::Good, text),
    }
}

/// One model backend: whether its key is there and whether it answers.
async fn backend(cfg: &Config, paths: &Paths, name: &str) -> Check {
    let Some(p) = cfg.providers.get(name) else { return Check::new("provider", Level::Bad, format!("{name} is not set up")) };
    let local = p.base_url.contains("127.0.0.1") || p.base_url.contains("localhost") || p.kind == "mock";
    let has_key = !config::api_key(paths, name, p).is_empty();
    let key = match (has_key, local) {
        (true, _) => "key found",
        (false, true) => "no key (local)",
        (false, false) => "NO KEY",
    };
    let head = format!("{name} ({}) {} [{key}]", p.kind, p.base_url);
    let (default, _) = config::split_model_ref(&cfg.model.default);
    let compacts = (name == default).then(|| format!("the default: it compacts at {} tokens", fmt_tokens(cfg.compact_limit(name))));
    let done = |level, said: String| {
        let check = Check::new("provider", level, format!("{head}: {said}"));
        compacts.iter().fold(check, |c, line| c.with(line.clone()))
    };
    let client = match provider::build(cfg, paths, name) {
        Ok(client) => client,
        Err(e) => return done(Level::Bad, format!("ERROR: {e:#}")),
    };
    let began = Instant::now();
    match tokio::time::timeout(Duration::from_secs(15), client.list_models()).await {
        Ok(Ok(models)) => {
            let level = if has_key || local { Level::Good } else { Level::Warn };
            done(level, format!("reachable, {} models, {} ms", models.len(), began.elapsed().as_millis()))
        }
        Ok(Err(e)) => done(Level::Bad, format!("ERROR: {}", first_line(&format!("{e:#}"), 120))),
        Err(_) => done(Level::Bad, "ERROR: no answer in 15s".to_string()),
    }
}

/// Everything that is read from this machine, without asking anything over
/// the network. It reads files and runs `id` and `sudo -n true`, so it is
/// kept off the thread that draws.
fn local(paths: &Paths, cfg: &Config) -> Vec<Check> {
    let mut out = Vec::new();
    let file = paths.config_file();
    out.push(match file.exists() {
        true => Check::new("config", Level::Good, file.display().to_string()),
        false => Check::new("config", Level::Bad, format!("{}  MISSING: run `narsil setup`", file.display())),
    });
    for (label, p) in [("SOUL.md", paths.soul_file()), ("AGENTS.md", paths.agents_file())] {
        out.push(match p.exists() {
            true => Check::new(label, Level::Good, "present"),
            false => Check::new(label, Level::Note, "missing (setup creates it)"),
        });
    }
    out.push(match cfg.model.default.is_empty() {
        true => Check::new("model", Level::Bad, "(none): `narsil setup`, or /model, chooses one"),
        false => Check::new("model", Level::Good, cfg.model.default.clone()),
    });
    out.push(match service::unit_path().exists() {
        true => Check::new("service", Level::Good, format!("{} unit installed", service::manager())),
        false => Check::new("service", Level::Note, "not installed (`narsil service install` restarts the daemon after a crash, and starts it at login)"),
    });
    out.push(sudo(cfg));
    out.push(Check::new("permissions", Level::Note, format!("chats: {}, goals: {}", cfg.permissions.mode, cfg.permissions.goal_mode)));
    let store = Store::open(&paths.db_file());
    let root = memory::root(cfg, paths);
    out.push(match &store {
        Ok(store) => {
            // Looking only: a health check must not move the folder under a running daemon.
            let n = store.memory_durable().map(|m| m.len()).unwrap_or(0);
            let at = root.dir.display();
            match memory::folder_state(&root) {
                Some(true) => Check::new("memory", Level::Good, format!("{at} ({n} notes)")),
                Some(false) => {
                    Check::new("memory", Level::Note, format!("{at} ({n} entries; the folder is set up when the daemon next starts or reloads)"))
                }
                None => Check::new("memory", Level::Bad, format!("{at} (NOT REACHABLE, {n} entries served from the index)")),
            }
        }
        Err(e) => Check::new("memory", Level::Bad, format!("{} ({e:#})", root.dir.display())),
    });
    let recorded = store.and_then(|s| s.spans_since(0)).map(|s| s.len()).unwrap_or(0);
    let mut told = Check::new(
        "telemetry",
        Level::Note,
        format!(
            "log level {}, {} format; {recorded} spans recorded, kept {} days (`narsil trace`, `narsil stats`)",
            std::env::var("NARSIL_LOG").unwrap_or_else(|_| cfg.telemetry.level.clone()),
            cfg.telemetry.log_format,
            cfg.telemetry.keep_days
        ),
    );
    for (what, path) in telemetry::locations(paths) {
        told = told.with(format!("{what}: {}", path.display()));
    }
    out.push(told);
    out.push(match (cfg.llmfit.command.trim().is_empty(), tools::local::program(cfg)) {
        (true, _) => Check::new("llmfit", Level::Note, "switched off ([llmfit] command is empty)"),
        (false, Some(found)) => {
            Check::new("llmfit", Level::Good, format!("{} (the agent can ask it which local models this machine runs)", found.display()))
        }
        (false, None) => {
            Check::new("llmfit", Level::Note, "not installed (`brew install llmfit`): the agent cannot say which local models fit this machine")
        }
    });
    out.push(vault(cfg));
    out.push(match voice::configured(&cfg.voice) {
        Ok(()) => Check::new("voice", Level::Good, "configured (F2 in the TUI)"),
        Err(e) => Check::new("voice", Level::Note, e.to_string()),
    });
    out
}

/// Whether the agent may use sudo, and whether it could without a person there.
fn sudo(cfg: &Config) -> Check {
    let groups = std::process::Command::new("id").arg("-nG").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let in_admin = groups.split_whitespace().any(|g| g == "wheel" || g == "sudo");
    let nopasswd = std::process::Command::new("sudo")
        .args(["-n", "true"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    Check::new(
        "sudo",
        Level::Note,
        format!(
            "{}; account {} wheel/sudo; {}",
            if cfg.privilege.sudo { "allowed in config" } else { "disabled in config" },
            if in_admin { "is in" } else { "is NOT in" },
            if nopasswd { "passwordless (usable unattended)" } else { "needs a password (fails fast inside narsil)" }
        ),
    )
}

/// The Obsidian vault: whether one is set, whether it can be reached, and
/// whether `[obsidian] vault` names the vault itself.
fn vault(cfg: &Config) -> Check {
    let set = cfg.obsidian.vault.trim();
    if set.is_empty() {
        return Check::new("obsidian", Level::Note, "not set up (`narsil setup --obsidian <vault folder>`)");
    }
    let Some(v) = obsidian::Vault::open(cfg) else {
        return Check::new("obsidian", Level::Bad, format!("{set} is NOT REACHABLE (is its drive mounted?)"));
    };
    let mut check =
        Check::new("obsidian", Level::Good, format!("{} ({} notes open to narsil), narsil's notes under {}/", v.root.display(), v.notes().len(), v.folder));
    if v.closed.by_user > 0 {
        check = check.with(format!("closed to narsil: {}", cfg.obsidian.exclude.join(", ")));
    }
    for p in &v.closed.problems {
        check.level = Level::Warn;
        check = check.with(format!("! exclude {p}"));
    }
    if let Some(inner) = v.vault_inside() {
        check.level = Level::Warn;
        check = check.with(format!(
            "! this folder is not a vault itself, but {} is. Set [obsidian] vault to that: as it stands, narsil's notes are \
             outside the vault Obsidian opens, and the folders beside it are searched as if they were your notes.",
            inner.display()
        ));
    }
    check
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(level: Level) -> Check {
        Check::new("x", level, "y")
    }

    #[test]
    fn the_verdict_counts_what_wants_looking_at() {
        use Level::*;
        assert_eq!(verdict(&[check(Good), check(Note)]), "all is well");
        assert_eq!(verdict(&[check(Good), check(Warn)]), "working, with 1 thing to look at");
        assert_eq!(verdict(&[check(Bad), check(Good)]), "1 problem");
        assert_eq!(verdict(&[check(Bad), check(Bad), check(Warn), check(Warn)]), "2 problems, and 2 more things to look at");
        assert_eq!(tally(&[check(Good), check(Good), check(Note), check(Warn), check(Bad)]), (2, 1, 1, 1));
        assert_eq!(verdict(&[]), "all is well");
    }

    #[tokio::test]
    async fn a_fresh_narsil_is_looked_over_without_a_daemon_or_a_network() {
        let dir = std::env::temp_dir().join(format!("narsil-doctor-{}-{}", std::process::id(), crate::util::new_id()));
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        paths.ensure().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        run(paths, tx).await;
        let mut checks = Vec::new();
        while let Ok(check) = rx.try_recv() {
            checks.push(check);
        }
        let of = |name: &str| checks.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("no {name} check in {checks:#?}"));
        assert_eq!(checks[0].name, "narsil");
        assert_eq!(of("daemon").level, Level::Note, "none is running there");
        assert_eq!(of("config").level, Level::Bad, "nothing has been set up");
        assert!(of("config").text.contains("run `narsil setup`"));
        assert_eq!(of("obsidian").level, Level::Note);
        for name in ["SOUL.md", "AGENTS.md", "model", "service", "sudo", "permissions", "memory", "telemetry", "llmfit", "voice", "provider"] {
            of(name);
        }
        assert!(tally(&checks).3 >= 1 && verdict(&checks).contains("problem"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
