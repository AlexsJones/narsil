//! Starting and stopping the daemon, and running it under systemd or, on macOS, launchd.

use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::client::Conn;
use crate::config::Paths;
use crate::proto::Command;
use crate::util;

const UNIT: &str = "narsil.service";
/// The name of the launchd job, on macOS, where there is no systemd.
const LABEL: &str = "dev.narsil.daemon";
const MAC: bool = cfg!(target_os = "macos");

/// What keeps the daemon running on this system.
pub fn manager() -> &'static str {
    if MAC { "launchd" } else { "systemd" }
}

/// The file that tells the manager about the daemon: a systemd unit, or a launchd job.
pub fn unit_path() -> PathBuf {
    if MAC {
        return util::home().join("Library/LaunchAgents").join(format!("{LABEL}.plist"));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| util::home().join(".config"))
        .join("systemd/user")
        .join(UNIT)
}

/// The unit only manages the default instance, not a NARSIL_HOME one.
fn managed() -> bool {
    std::env::var_os("NARSIL_HOME").is_none() && unit_path().exists()
}

/// Whether the running daemon is the unit's own. One started before the unit was installed, or
/// by hand, is not, and asking the manager to stop it does nothing.
fn running_managed() -> bool {
    if !managed() {
        return false;
    }
    if MAC {
        let job = std::process::Command::new("launchctl").args(["print", &job()]).output();
        return job.is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("state = running"));
    }
    systemctl(&["is-active", "--quiet", UNIT]).unwrap_or(false)
}

/// The program the unit runs, when it is not the one running now: `narsil restart` from a new
/// build then starts the old one, since the unit names its program in full.
fn unit_runs_another() -> Option<PathBuf> {
    unit_runs_other_than(&std::env::current_exe().ok()?)
}

/// The program the unit runs, when it is not `ours`. After an update the program to ask about
/// is the new one, which is not the file this process runs from.
pub fn unit_runs_other_than(ours: &std::path::Path) -> Option<PathBuf> {
    if !managed() {
        return None;
    }
    let unit = std::fs::read_to_string(unit_path()).ok()?;
    let theirs = if MAC { plist_program(&unit)? } else { PathBuf::from(unit.lines().find_map(|l| l.strip_prefix("ExecStart="))?.strip_suffix(" daemon")?) };
    let same = theirs.canonicalize().ok().zip(ours.canonicalize().ok()).is_some_and(|(a, b)| a == b);
    (!same).then_some(theirs)
}

fn systemctl(args: &[&str]) -> Result<bool> {
    let status = std::process::Command::new("systemctl").arg("--user").args(args).status().context("running systemctl")?;
    Ok(status.success())
}

fn launchctl(args: &[&str]) -> Result<bool> {
    let status = std::process::Command::new("launchctl").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().context("running launchctl")?;
    Ok(status.success())
}

/// Where launchd keeps this user's jobs, and the daemon's own among them.
fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

fn job() -> String {
    format!("{}/{LABEL}", domain())
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The launchd job. Like the systemd unit: started at login, and again if it fails, but not
/// after it was asked to stop. launchd gives a job almost no PATH, so it is given this one.
fn plist(exe: &std::path::Path, log: &std::path::Path, path: &str) -> String {
    let (exe, log, path) = (xml(&exe.to_string_lossy()), xml(&log.to_string_lossy()), xml(path));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         <key>Label</key>\n<string>{LABEL}</string>\n\
         <key>ProgramArguments</key>\n<array>\n<string>{exe}</string>\n<string>daemon</string>\n</array>\n\
         <key>RunAtLoad</key>\n<true/>\n\
         <key>KeepAlive</key>\n<dict>\n<key>SuccessfulExit</key>\n<false/>\n</dict>\n\
         <key>ThrottleInterval</key>\n<integer>3</integer>\n\
         <key>EnvironmentVariables</key>\n<dict>\n<key>PATH</key>\n<string>{path}</string>\n</dict>\n\
         <key>StandardOutPath</key>\n<string>{log}</string>\n\
         <key>StandardErrorPath</key>\n<string>{log}</string>\n\
         </dict>\n</plist>\n"
    )
}

/// The program a launchd job written by `plist` runs.
fn plist_program(plist: &str) -> Option<PathBuf> {
    let mut lines = plist.lines().skip_while(|l| !l.contains("<key>ProgramArguments</key>")).skip(2);
    let program = lines.next()?.strip_prefix("<string>")?.strip_suffix("</string>")?;
    Some(PathBuf::from(program.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")))
}

pub async fn ping(paths: &Paths) -> Option<serde_json::Value> {
    let conn = Conn::connect(paths).await.ok()?;
    tokio::time::timeout(Duration::from_secs(3), conn.call(Command::Status)).await.ok()?.ok()
}

/// The narsil program to run in order to restart the daemon: the one this was
/// started as, found afresh, so that after an update it is the new one. (The
/// file this process itself runs from may have been replaced and be gone.)
pub fn program() -> std::path::PathBuf {
    let started_as = std::env::args_os().next().map(std::path::PathBuf::from).unwrap_or_else(|| "narsil".into());
    // With a folder in it, it names a file; a bare name is looked up on the PATH when it is run.
    if started_as.components().count() > 1 && started_as.exists() { started_as } else { "narsil".into() }
}

/// What to say when the daemon is one version of narsil and the program talking to it another.
/// A restart only helps if it starts this program: a unit that names another one (a second
/// install, say Homebrew's beside cargo's) starts that one again, however often it is restarted.
pub fn another_version(daemon: &str, ours: &str, unit: Option<&std::path::Path>) -> String {
    match unit {
        Some(theirs) => format!(
            "the daemon is narsil {daemon} and this program is narsil {ours}. The {} unit runs {}, not this program, \
             so `narsil restart` starts that one again: update it, or run `narsil service install` and then `narsil restart` \
             to run the daemon from here. Sessions and work in flight are kept.",
            manager(),
            theirs.display()
        ),
        None => format!(
            "the daemon is narsil {daemon} and this program is narsil {ours}. Run `narsil restart` (or /daemonrestart in the TUI) \
             to start the daemon as this one: sessions and work in flight are kept."
        ),
    }
}

/// What to say if the running daemon is not the narsil program on disk: it
/// is another version, or it was started before the program was last replaced
/// (an upgrade, a rebuild) and is still the old one. None of what is new is in
/// force until the daemon is this program.
/// `status` is what the daemon answered to a status request.
pub fn outdated(status: &serde_json::Value) -> Option<String> {
    if let Some(daemon) = status["version"].as_str().filter(|v| *v != crate::VERSION) {
        return Some(another_version(daemon, crate::VERSION, unit_runs_another().as_deref()));
    }
    let up = Duration::from_secs(status["uptime_secs"].as_u64()?);
    let started = std::time::SystemTime::now().checked_sub(up)?;
    let replaced = std::env::current_exe().ok()?.metadata().ok()?.modified().ok()?;
    // A daemon started by this very program begins a moment after the file was written.
    (replaced > started + Duration::from_secs(2)).then(|| {
        "narsil has been updated since its daemon started, so the daemon is still the older version. \
         Run `narsil restart` (or /daemonrestart in the TUI) to use the new one: sessions and work in flight are kept."
            .to_string()
    })
}

fn read_pid(paths: &Paths) -> Option<i32> {
    std::fs::read_to_string(paths.pid_file()).ok()?.trim().parse().ok()
}

/// Whether a process is still running. One that has exited but has not been
/// collected by whoever started it (a TUI that started the daemon and is still
/// open) still has its number, and is not running.
fn pid_alive(pid: i32) -> bool {
    if unsafe { libc::kill(pid, 0) } != 0 {
        return false;
    }
    // Linux says what state it is in; elsewhere `ps` does.
    let state = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        // "1234 (name) S ...": the state follows the name, which may itself hold spaces and brackets.
        Ok(stat) => stat.rsplit_once(')').and_then(|(_, rest)| rest.trim_start().chars().next()),
        Err(_) => std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().chars().next()),
    };
    state != Some('Z')
}

/// Start the daemon in the background and wait until it answers.
pub async fn start(paths: &Paths, quiet: bool) -> Result<()> {
    paths.ensure()?;
    if ping(paths).await.is_some() {
        if !quiet {
            println!("narsil is already running");
        }
        return Ok(());
    }
    if managed() {
        if MAC {
            // launchd loads the job at login; one installed or stopped since then is not loaded,
            // and loading one that already is fails, which is no matter.
            let _ = launchctl(&["bootstrap", &domain(), &unit_path().to_string_lossy()]);
            if !launchctl(&["kickstart", &job()])? {
                bail!("launchctl kickstart {} failed; check {}", job(), paths.log_file().display());
            }
        } else if !systemctl(&["start", UNIT])? {
            bail!("systemctl --user start {UNIT} failed; see `journalctl --user -u narsil`");
        }
        if let Some(theirs) = unit_runs_another().filter(|_| !quiet) {
            println!("note: the {} unit runs {}, not this program; `narsil service install` points it here", manager(), theirs.display());
        }
    } else {
        let exe = std::env::current_exe().context("locating the narsil binary")?;
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(paths.log_file())
            .with_context(|| format!("opening {}", paths.log_file().display()))?;
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("daemon").stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        // Detach from this terminal and session so the daemon outlives it.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut daemon = cmd.spawn().context("starting the daemon")?;
        // If this process outlives the daemon (a TUI that started it), collect it when it
        // exits, so that it does not linger as a process that has ended but still has a number.
        std::thread::spawn(move || {
            let _ = daemon.wait();
        });
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if ping(paths).await.is_some() {
            if !quiet {
                println!("narsil started (log: {})", paths.log_file().display());
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("the daemon did not come up; check {}", paths.log_file().display())
}

/// Ask the daemon to stop. Work in flight is suspended and resumes on the next start.
pub async fn stop(paths: &Paths) -> Result<()> {
    let pid = read_pid(paths);
    let running = ping(paths).await.is_some();
    if !running && !pid.is_some_and(pid_alive) {
        println!("narsil is not running");
        return Ok(());
    }
    if running_managed() {
        // launchd unloads the job as it stops it, so the next start reads the job afresh.
        if MAC { launchctl(&["bootout", &job()])? } else { systemctl(&["stop", UNIT])? };
    } else if let Ok(conn) = Conn::connect(paths).await {
        let _ = conn.call(Command::Shutdown).await;
    } else if let Some(pid) = pid {
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let alive = pid.is_some_and(pid_alive) || ping(paths).await.is_some();
        if !alive {
            println!("narsil stopped; unfinished work resumes on the next start");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    if let Some(pid) = pid.filter(|p| pid_alive(*p)) {
        unsafe { libc::kill(pid, libc::SIGKILL) };
        println!("narsil did not stop in time and was killed; unfinished work resumes on the next start");
        return Ok(());
    }
    bail!("could not stop the daemon")
}

pub async fn status(paths: &Paths) -> Result<()> {
    let Some(st) = ping(paths).await else {
        println!("narsil is not running");
        return Ok(());
    };
    let up = st["uptime_secs"].as_u64().unwrap_or(0);
    println!(
        "narsil {} is running (pid {}, up {}h{:02}m){}",
        st["version"].as_str().unwrap_or("?"),
        st["pid"],
        up / 3600,
        (up % 3600) / 60,
        if running_managed() { format!(", managed by {}", manager()) } else { String::new() }
    );
    if let Some(warning) = outdated(&st) {
        println!("  ! {warning}");
    }
    let model = st["model"].as_str().unwrap_or("");
    println!("  model:    {}", if model.is_empty() { "(not configured; run `narsil setup`)" } else { model });
    let running: Vec<&str> = st["running"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
    println!("  running:  {} session(s){}", running.len(), if running.is_empty() { String::new() } else { format!(": {}", running.join(", ")) });
    // What is in flight this moment, innermost steps only: a model call, a tool, a wait.
    let doing: Vec<crate::store::SpanRow> = serde_json::from_value(st["doing"].clone()).unwrap_or_default();
    let now = crate::telemetry::now_ms();
    for s in doing.iter().filter(|s| !doing.iter().any(|other| other.parent == Some(s.id))) {
        // Named as in the log, so the same id finds it there: session, or session>subagent name, and the goal.
        let who = crate::telemetry::Who::of(s);
        let what = util::first_line(&format!("{} {} {}", s.kind.replace('_', " "), s.what, s.text("summary")), 70);
        println!("  now:      [{who}] {} for {}", what.trim(), crate::telemetry::fmt_ms(now - s.start_ms));
    }
    let goals = st["goals"].as_array().cloned().unwrap_or_default();
    if goals.is_empty() {
        println!("  goals:    none open");
    }
    for g in goals {
        println!(
            "  goal {}  {:<9} turn {:<4} {}",
            g["id"].as_str().unwrap_or(""),
            g["status"].as_str().unwrap_or(""),
            g["iterations"],
            util::first_line(g["objective"].as_str().unwrap_or(""), 70)
        );
    }
    Ok(())
}

/// Install a systemd user unit, or on macOS a launchd job, so the daemon
/// restarts after a crash and starts at login.
pub fn install(paths: &Paths) -> Result<()> {
    let exe = std::env::current_exe().context("locating the narsil binary")?;
    if MAC {
        let path = unit_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        paths.ensure()?;
        // A job loaded from an older file and not running would be started as the old one.
        if !running_managed() {
            let _ = launchctl(&["bootout", &job()]);
        }
        std::fs::write(&path, plist(&exe, &paths.log_file(), &std::env::var("PATH").unwrap_or_default()))?;
        println!("wrote {}", path.display());
        println!("enabled: narsil now starts at login and restarts if it crashes");
        println!();
        println!("Two things to know:");
        println!("  - A service does not see your shell's environment, beyond the PATH it was");
        println!("    installed with. API keys must be in {}", paths.credentials_file().display());
        println!("    (narsil setup offers to store them).");
        println!("  - The service stops when you log out, and starts again when you log in.");
        println!();
        println!("Start it now with: narsil start");
        return Ok(());
    }
    let unit = format!(
        "[Unit]\nDescription=narsil agent harness\nAfter=network-online.target\n\n\
         [Service]\nExecStart={} daemon\nRestart=on-failure\nRestartSec=3\n\
         StandardOutput=append:{log}\nStandardError=append:{log}\n\n\
         [Install]\nWantedBy=default.target\n",
        exe.display(),
        log = paths.log_file().display()
    );
    let path = unit_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    paths.ensure()?;
    std::fs::write(&path, unit)?;
    println!("wrote {}", path.display());
    if !systemctl(&["daemon-reload"])? || !systemctl(&["enable", UNIT])? {
        bail!("systemctl could not enable the unit");
    }
    println!("enabled: narsil now starts at login and restarts if it crashes");
    println!();
    println!("Two things to know:");
    println!("  - A service does not see your shell's environment. API keys must be in");
    println!("    {} (narsil setup offers to store them).", paths.credentials_file().display());
    println!("  - User services stop when you log out. For work that should continue after");
    println!("    logout or across reboots, run:  loginctl enable-linger {}", util::current_user());
    println!();
    println!("Start it now with: narsil start");
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let path = unit_path();
    if !path.exists() {
        println!("no {} unit is installed", manager());
        return Ok(());
    }
    if MAC {
        let _ = launchctl(&["bootout", &job()]);
        std::fs::remove_file(&path)?;
        println!("removed {}", path.display());
        return Ok(());
    }
    let _ = systemctl(&["disable", "--now", UNIT]);
    std::fs::remove_file(&path)?;
    let _ = systemctl(&["daemon-reload"]);
    println!("removed {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launchd_job_names_its_program() {
        let exe = PathBuf::from("/Users/a & b/.cargo/bin/narsil");
        let job = plist(&exe, std::path::Path::new("/tmp/narsil.log"), "/opt/homebrew/bin:/usr/bin");
        assert_eq!(plist_program(&job), Some(exe));
        assert!(job.contains("<string>/Users/a &amp; b/.cargo/bin/narsil</string>\n<string>daemon</string>"));
    }

    #[test]
    fn a_daemon_of_another_version_is_reported_whenever_it_started() {
        // Started a moment ago, so by the clock alone it would pass for current.
        let status = serde_json::json!({ "version": "0.0.1", "uptime_secs": 1 });
        let said = outdated(&status).expect("another version is outdated");
        assert!(said.contains("the daemon is narsil 0.0.1"), "{said}");
        assert!(said.contains(crate::VERSION), "{said}");
    }

    #[test]
    fn a_unit_that_runs_another_program_is_named_since_a_restart_would_not_help() {
        let said = another_version("0.15.0", "0.20.0", Some(std::path::Path::new("/home/me/.cargo/bin/narsil")));
        assert!(said.contains("/home/me/.cargo/bin/narsil") && said.contains("narsil service install"), "{said}");
        let said = another_version("0.15.0", "0.20.0", None);
        assert!(said.contains("narsil restart") && !said.contains("service install"), "{said}");
    }
}
