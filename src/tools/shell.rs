//! The shell tool. Commands run in their own session and process group with
//! no terminal, so they can be killed as a unit and can never sit waiting on a
//! password or confirmation prompt.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use regex::Regex;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

use super::{ToolCtx, ToolOutput, opt_str, opt_u64, resolve, str_arg};
use crate::config::ShellConfig;

const CAPTURE_LIMIT: usize = 4 * 1024 * 1024;

static PRIVILEGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(^|[\s;&|(`])(sudo|su|doas|pkexec|run0)(\s|$)").unwrap());

pub fn uses_privilege(command: &str) -> bool {
    PRIVILEGE.is_match(command)
}

pub async fn bash(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    let input = &ctx.call.input;
    let command = str_arg(input, "command")?;
    let cfg = ctx.cfg;
    for rule in cfg.permissions.deny.iter().filter(|r| !r.trim().is_empty()) {
        if command.contains(rule.as_str()) {
            return Ok(ToolOutput::err(format!(
                "Refused: this command matches the deny rule {rule:?} in narsil's config."
            )));
        }
    }
    if !cfg.privilege.sudo && uses_privilege(command) {
        return Ok(ToolOutput::err(
            "Refused: privilege escalation is disabled ([privilege] sudo = false in narsil's config).",
        ));
    }
    let timeout = opt_u64(input, "timeout_secs")
        .unwrap_or(cfg.shell.default_timeout_secs)
        .clamp(1, cfg.shell.max_timeout_secs.max(1));
    // On another machine the command is the host's to run, and nothing below
    // (the vault, kubeconfig, this machine's shell) has to do with it.
    if let Some((host, dir)) = crate::remote::split(&ctx.session.cwd) {
        let given = opt_str(input, "cwd");
        if given.is_some_and(|d| crate::remote::crosses(&ctx.session.cwd, d)) {
            return Ok(ToolOutput::err(format!("this session works on {host}: a directory on another machine cannot be reached from it")));
        }
        let dir = match given {
            Some(d) => crate::remote::resolve(dir, crate::remote::split(d.trim()).map(|(_, path)| path).unwrap_or(d)),
            None => dir.to_string(),
        };
        let link = crate::remote::Link::to(cfg, &ctx.engine.paths, host)?;
        let out = link.shell(&dir, command, Duration::from_secs(timeout), ctx.cancel).await?;
        let end = match out.cut {
            Some(crate::remote::Cut::TimedOut) => Ended::TimedOut,
            Some(crate::remote::Cut::Cancelled) => Ended::Cancelled,
            None => Ended::Code(out.code),
        };
        let trimmed = |text: String| text.trim_end().to_string();
        let mut said = report(trimmed(out.text()), trimmed(out.stderr.clone()), end, Duration::from_secs(timeout));
        if out.unreached() {
            said.content.push_str(&format!("\n[255 is what ssh answers when it could not reach {host} or lost the connection; the command may not have run]"));
        }
        return Ok(said);
    }
    let cwd = match opt_str(input, "cwd") {
        Some(d) => resolve(&ctx.session.cwd, d),
        None => std::path::PathBuf::from(&ctx.session.cwd),
    };
    if let Some(why) = crate::obsidian::Vault::open(cfg).and_then(|v| v.refuses_shell(command, &cwd)) {
        return Ok(ToolOutput::err(why));
    }
    // Journal the process group, tagged so it can be recognized later: if the
    // harness dies mid-command, recovery stops the orphan instead of leaving
    // it running behind the agent's back.
    let marker = format!("{}:{}:{}", ctx.session.id, ctx.call.message_id, ctx.call.seq);
    let journal = |pgid: i32| {
        let state = orphan_state(pgid, &marker);
        let _ = ctx.engine.store.tool_call_set_state(&ctx.session.id, ctx.call, &state);
    };
    // With `[tui] kube_agent`, kubectl here is on the context chosen with /kubeconfig, through a
    // kubeconfig of narsil's own; one set for the shell in the config stands.
    #[cfg_attr(not(feature = "k8s"), allow(unused_mut))]
    let mut shell = cfg.shell.clone();
    #[cfg(feature = "k8s")]
    if cfg.tui.kube_agent && !shell.env.contains_key("KUBECONFIG") {
        let dir = ctx.engine.paths.runtime_dir.clone();
        let chosen = cfg.tui.kube_context.clone();
        match tokio::task::spawn_blocking(move || crate::k8s::agent_kubeconfig(&chosen, &dir)).await {
            Ok(Ok(Some(path))) => {
                shell.env.insert("KUBECONFIG".into(), path.to_string_lossy().into_owned());
            }
            Ok(Ok(None)) => {}
            Ok(Err(why)) => tracing::warn!(session = ctx.session.id.as_str(), "the agent's shell keeps its own kubeconfig: {why}"),
            Err(e) => tracing::warn!(session = ctx.session.id.as_str(), "the agent's shell keeps its own kubeconfig: {e}"),
        }
    }
    run_command(&shell, command, &cwd, Duration::from_secs(timeout), ctx.cancel, &marker, &journal).await
}

/// The commands the user is running themselves, by the name the client gave each, to stop one by.
static BY_USER: LazyLock<Mutex<std::collections::HashMap<String, CancellationToken>>> = LazyLock::new(Default::default);

/// How a note about a command of the user's own begins.
pub const USER_NOTE: &str = "[narsil] The user ran a command themselves";

/// Run a command the user typed themselves (`!` in the TUI) in `place`: a
/// directory here, or `host:/dir`. It is theirs, so nothing is asked and the
/// rules that hold the agent back (the deny list, sudo) do not apply. It has
/// as long as the longest the agent may have.
pub async fn by_user(engine: &Arc<crate::engine::Engine>, place: &str, command: &str, id: &str) -> Result<ToolOutput> {
    let cfg = engine.cfg();
    let timeout = Duration::from_secs(cfg.shell.max_timeout_secs.max(1));
    let cancel = CancellationToken::new();
    BY_USER.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_string(), cancel.clone());
    let ran = async {
        if let Some((host, dir)) = crate::remote::split(place) {
            let link = crate::remote::Link::to(&cfg, &engine.paths, host)?;
            let out = link.shell(dir, command, timeout, &cancel).await?;
            let end = match out.cut {
                Some(crate::remote::Cut::TimedOut) => Ended::TimedOut,
                Some(crate::remote::Cut::Cancelled) => Ended::Cancelled,
                None => Ended::Code(out.code),
            };
            let mut said = report(out.text().trim_end().to_string(), out.stderr.trim_end().to_string(), end, timeout);
            if out.unreached() {
                said.content.push_str(&format!("\n[255 is what ssh answers when it could not reach {host} or lost the connection; the command may not have run]"));
            }
            return Ok(said);
        }
        run_command(&cfg.shell, command, Path::new(place), timeout, &cancel, &format!("user:{id}"), &|_| {}).await
    }
    .await;
    BY_USER.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    ran
}

/// Stop a command started with [`by_user`]. Whether there was one.
pub fn stop_by_user(id: &str) -> bool {
    match BY_USER.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
        Some(cancel) => {
            cancel.cancel();
            true
        }
        None => false,
    }
}

/// The note that shows the agent a command the user ran: where, the command, what it printed.
pub fn user_note(place: &str, command: &str, output: &str) -> String {
    let at = match crate::remote::split(place) {
        Some((host, dir)) => format!("on the host {host}, in {dir}"),
        None => format!("in {place}"),
    };
    let output = crate::util::truncate_middle(output, 30_000);
    format!("{USER_NOTE} ({at}); what it printed follows. Nothing is asked of you by it: it is there to be asked about.\n$ {}\n---\n{output}", command.trim())
}

/// A note made by [`user_note`], taken apart again: where, the command, what it printed.
pub fn read_user_note(text: &str) -> Option<(String, String, String)> {
    let rest = text.strip_prefix(USER_NOTE)?.strip_prefix(" (")?;
    let (head, rest) = rest.split_once("\n$ ")?;
    let (command, output) = rest.split_once("\n---\n").unwrap_or((rest.strip_suffix("\n---").unwrap_or(rest), ""));
    let at = head.split_once("); ")?.0;
    Some((at.to_string(), command.to_string(), output.to_string()))
}

/// What the journal keeps about a running command so that recovery can find
/// it again: its process group, the marker in its environment, and when the
/// group leader started (where the environment cannot be read, as on macOS).
pub fn orphan_state(pgid: i32, marker: &str) -> serde_json::Value {
    let mut state = serde_json::json!({ "pgid": pgid, "marker": marker });
    if let Some(started) = start_time(pgid as i64) {
        state["started"] = started.into();
    }
    state
}

/// Stop a command left running by a crashed harness. The process is only
/// killed if it is still the one that was started, so a recycled process id is
/// never touched. Returns whether something was killed.
pub fn kill_orphan(state: &serde_json::Value) -> bool {
    let (Some(pgid), Some(marker)) = (state["pgid"].as_i64(), state["marker"].as_str()) else {
        return false;
    };
    if !same_process(pgid, &format!("NARSIL_CALL={marker}"), state["started"].as_str()) {
        return false;
    }
    unsafe { libc::killpg(pgid as i32, libc::SIGKILL) };
    true
}

/// Whether this process is the one that was started with `NAME=value` in its
/// environment (or, failing a readable environment, at time `started`).
fn same_process(pid: i64, variable: &str, started: Option<&str>) -> bool {
    // Linux says so directly.
    if let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) {
        return environ.split(|b| *b == 0).any(|kv| kv == variable.as_bytes());
    }
    // macOS has no /proc and does not show another process's environment,
    // not even through `ps e` for the same user, so fall back to the start
    // time: a recycled process id has a later one.
    started.is_some_and(|s| start_time(pid).as_deref() == Some(s))
}

/// When a process started, to the microsecond, where the system says so cheaply.
#[cfg(target_os = "macos")]
fn start_time(pid: i64) -> Option<String> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let got = unsafe {
        libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size)
    };
    (got == size).then(|| format!("{}.{:06}", info.pbi_start_tvsec, info.pbi_start_tvusec))
}

#[cfg(not(target_os = "macos"))]
fn start_time(_pid: i64) -> Option<String> {
    None
}

fn capture<R: AsyncRead + Unpin + Send + 'static>(mut reader: R, buf: Arc<Mutex<Vec<u8>>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // Keep draining past the limit so the child never blocks on a full pipe.
                    let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                    if b.len() < CAPTURE_LIMIT {
                        b.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
    })
}

enum Ended {
    /// Its exit code; None when a signal ended it.
    Code(Option<i32>),
    TimedOut,
    Cancelled,
}

pub async fn run_command(
    shell: &ShellConfig,
    command: &str,
    cwd: &Path,
    timeout: Duration,
    cancel: &CancellationToken,
    marker: &str,
    on_spawn: &(dyn Fn(i32) + Send + Sync),
) -> Result<ToolOutput> {
    if !cwd.is_dir() {
        return Ok(ToolOutput::err(format!("working directory does not exist: {}", cwd.display())));
    }
    let mut cmd = tokio::process::Command::new(&shell.program);
    // The command travels in the environment and is evaluated from there, so
    // it is not on the shell's own command line. Otherwise `pkill -f pattern`
    // or `pgrep -f pattern` inside the command matches the shell running it,
    // and the command kills itself.
    let name = Path::new(&shell.program).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if matches!(name.as_str(), "bash" | "sh" | "zsh" | "dash" | "ksh") {
        cmd.arg("-c").arg("c=$NARSIL_COMMAND; unset NARSIL_COMMAND; eval \"$c\"").env("NARSIL_COMMAND", command);
    } else {
        cmd.arg("-c").arg(command);
    }
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("TERM", "dumb")
        .env("NARSIL", "1")
        .env("NARSIL_CALL", marker)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("PAGER", "cat")
        .envs(&shell.env)
        .kill_on_drop(true);
    // A new session: its own process group (so the whole tree can be killed)
    // and no controlling terminal (so nothing can prompt).
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().with_context(|| format!("starting {}", shell.program))?;
    let pgid = child.id().map(|p| p as i32);
    if let Some(pgid) = pgid {
        on_spawn(pgid);
    }
    let out = Arc::new(Mutex::new(Vec::new()));
    let err = Arc::new(Mutex::new(Vec::new()));
    let readers = [
        capture(child.stdout.take().expect("piped stdout"), out.clone()),
        capture(child.stderr.take().expect("piped stderr"), err.clone()),
    ];

    let ended = tokio::select! {
        status = child.wait() => Ended::Code(status?.code()),
        _ = tokio::time::sleep(timeout) => Ended::TimedOut,
        _ = cancel.cancelled() => Ended::Cancelled,
    };
    if !matches!(ended, Ended::Code(_)) {
        if let Some(pgid) = pgid {
            unsafe { libc::killpg(pgid, libc::SIGTERM) };
            if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                unsafe { libc::killpg(pgid, libc::SIGKILL) };
            }
        }
        let _ = child.wait().await;
    }
    // Readers end when the pipes close. A background grandchild may hold them
    // open, so do not wait for long.
    for r in readers {
        let abort = r.abort_handle();
        if tokio::time::timeout(Duration::from_millis(400), r).await.is_err() {
            abort.abort();
        }
    }

    let take = |b: &Arc<Mutex<Vec<u8>>>| {
        let bytes = b.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&bytes).trim_end().to_string()
    };
    Ok(report(take(&out), take(&err), ended, timeout))
}

/// What the agent is told of a command: its output, then how it ended if not well.
fn report(stdout: String, stderr: String, ended: Ended, timeout: Duration) -> ToolOutput {
    let mut text = stdout;
    if !stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(&stderr);
    }
    let note = |text: &mut String, n: String| {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&n);
    };
    let is_error = match ended {
        Ended::Code(Some(0)) => false,
        Ended::Code(Some(code)) => {
            note(&mut text, format!("[exit code {code}]"));
            true
        }
        Ended::Code(None) => {
            note(&mut text, "[killed by a signal]".to_string());
            true
        }
        Ended::TimedOut => {
            note(&mut text, format!("[timed out after {}s and was killed; output above is partial]", timeout.as_secs()));
            true
        }
        Ended::Cancelled => {
            note(&mut text, "[interrupted before it finished and was killed; output above is partial]".to_string());
            true
        }
    };
    ToolOutput { content: text, is_error }
}

#[cfg(test)]
mod user_tests {
    use super::*;

    #[test]
    fn a_note_about_the_users_command_reads_back_as_it_was_written() {
        let note = user_note("forge:/srv/app", "  ls -la\n", "a\nb");
        assert!(note.starts_with("[narsil] The user ran a command themselves (on the host forge, in /srv/app); "), "{note}");
        assert_eq!(read_user_note(&note), Some(("on the host forge, in /srv/app".into(), "ls -la".into(), "a\nb".into())));
        let quiet = user_note("/home/me/x", "true", "");
        assert_eq!(read_user_note(&quiet), Some(("in /home/me/x".into(), "true".into(), String::new())));
        assert_eq!(read_user_note(quiet.trim_end()), Some(("in /home/me/x".into(), "true".into(), String::new())), "what is stored may have lost its last line");
        assert_eq!(read_user_note("[narsil] This session now works on the host forge"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> ShellConfig {
        ShellConfig::default()
    }

    #[test]
    fn detects_privilege_escalation() {
        for c in ["sudo dnf install x", "ls && sudo -n true", "echo hi | sudo tee /etc/x", "su - root", "(sudo id)"] {
            assert!(uses_privilege(c), "{c}");
        }
        for c in ["ls /usr/share/sudoku", "echo pseudo", "cat sudoers.md", "git log --author=su"] {
            assert!(!uses_privilege(c), "{c}");
        }
    }

    #[tokio::test]
    async fn captures_output_and_exit_status() {
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let ok = run_command(&shell(), "echo out; echo err >&2", &cwd, Duration::from_secs(10), &cancel, "", &|_| {}).await.unwrap();
        assert!(!ok.is_error);
        assert_eq!(ok.content, "out\n[stderr]\nerr");
        let bad = run_command(&shell(), "echo nope; exit 3", &cwd, Duration::from_secs(10), &cancel, "", &|_| {}).await.unwrap();
        assert!(bad.is_error);
        assert_eq!(bad.content, "nope\n[exit code 3]");
    }

    #[tokio::test]
    async fn a_command_that_matches_processes_by_pattern_does_not_match_itself() {
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        // With the command on the shell's own command line, `pgrep -f` finds that
        // shell, and the `pkill -f` an agent would write next kills its own command.
        let probe = "pgrep -f narsil-selfmatch-probe-91 >/dev/null && echo matched-itself || echo clean; echo \"$0 ${NARSIL_COMMAND:-unset}\"";
        let out = run_command(&shell(), probe, &cwd, Duration::from_secs(10), &cancel, "", &|_| {}).await.unwrap();
        assert!(out.content.starts_with("clean\n"), "{}", out.content);
        assert!(out.content.contains(" unset"), "the command itself does not see how it was handed over: {}", out.content);
        // Quoting, variables and multiple lines pass through untouched.
        let tricky = "x='a \"b\" $c'; printf '%s|' \"$x\" \"$(echo two words)\"\necho; echo done";
        let out = run_command(&shell(), tricky, &cwd, Duration::from_secs(10), &cancel, "", &|_| {}).await.unwrap();
        assert_eq!(out.content, "a \"b\" $c|two words|\ndone");
    }

    #[tokio::test]
    async fn timeout_and_cancel_kill_the_whole_process_group() {
        let cwd = std::env::temp_dir();
        let started = std::time::Instant::now();
        let cancel = CancellationToken::new();
        // The inner sleep is a grandchild; killing only the shell would leave it holding the pipe.
        let out = run_command(&shell(), "echo begun; (sleep 30; echo late) ; echo never", &cwd, Duration::from_millis(300), &cancel, "", &|_| {})
            .await
            .unwrap();
        assert!(out.is_error && out.content.contains("timed out") && out.content.starts_with("begun"));
        assert!(!out.content.contains("never"));

        let cancel2 = CancellationToken::new();
        let c = cancel2.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            c.cancel();
        });
        let out = run_command(&shell(), "sleep 30", &cwd, Duration::from_secs(60), &cancel2, "", &|_| {}).await.unwrap();
        assert!(out.is_error && out.content.contains("interrupted"));
        assert!(started.elapsed() < Duration::from_secs(8), "neither case waited for the sleep");
    }

    #[tokio::test]
    async fn an_orphaned_command_is_recognized_by_its_marker_and_stopped() {
        let cwd = std::env::temp_dir();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let record = seen.clone();
        let on_spawn = move |pgid: i32| *record.lock().unwrap() = Some(pgid);
        let cancel = CancellationToken::new();
        let sh = shell();
        let task = tokio::spawn(async move {
            run_command(&sh, "sleep 30", &cwd, Duration::from_secs(60), &cancel, "sess:7:0", &on_spawn).await
        });
        let mut pgid = None;
        for _ in 0..100 {
            pgid = *seen.lock().unwrap();
            if pgid.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let pgid = pgid.expect("the command started");
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Some other call's process (another marker, another start) does not
        // match: nothing is touched.
        let other = serde_json::json!({ "pgid": pgid, "marker": "other:1:0", "started": "1.000000" });
        assert!(!kill_orphan(&other));
        assert!(kill_orphan(&orphan_state(pgid, "sess:7:0")));
        let out = tokio::time::timeout(Duration::from_secs(5), task).await.expect("ended promptly").unwrap().unwrap();
        assert!(out.is_error && out.content.contains("killed by a signal"), "{}", out.content);
    }

    #[tokio::test]
    async fn a_command_that_wants_a_terminal_fails_instead_of_hanging() {
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let out = run_command(&shell(), "read -p 'password: ' x </dev/tty; echo got=$x", &cwd, Duration::from_secs(5), &cancel, "", &|_| {})
            .await
            .unwrap();
        assert!(out.content.contains("got="), "ran to completion: {}", out.content);
        assert!(!out.content.contains("timed out"));
    }
}
