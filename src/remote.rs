//! Working on another machine over SSH, with nothing of narsil's installed there.
//!
//! A session's working directory says where it works. `/home/me/app` is a
//! directory here; `devbox:/srv/app` is `/srv/app` on the host `devbox`, the
//! way scp and rsync write it. While a session is in such a place its shell and
//! file tools act there: each call is one command sent through the system's
//! `ssh` and run by the host's own `sh`. The model, the journal, memory and the
//! work plan stay on this machine, filed under the place's name.
//!
//! Nothing here asks for a password: `ssh` is run without a terminal, so the
//! host has to be reachable with a key (see docs/ssh.md).

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::config::{Config, Paths, SshHost};

/// The mark of work done on another machine, wherever narsil shows it.
pub const MARK: &str = "⇄";

/// How much of a command's output is kept.
const CAPTURE_LIMIT: usize = 64 * 1024 * 1024;

/// A Unix socket's path may be about 104 bytes; ssh adds a suffix of its own
/// to the control path while it sets the connection up.
const CONTROL_PATH_ROOM: usize = 100 - 17;

// ---- places -----------------------------------------------------------------

/// The host and the directory there, if this working directory is on another machine.
pub fn split(cwd: &str) -> Option<(&str, &str)> {
    if cwd.starts_with('/') {
        return None;
    }
    let (host, dir) = cwd.split_once(':')?;
    (valid_name(host) && dir.starts_with('/')).then_some((host, dir))
}

pub fn is_remote(cwd: &str) -> bool {
    split(cwd).is_some()
}

/// The working directory that is `dir` on `host`.
pub fn join(host: &str, dir: &str) -> String {
    format!("{host}:{dir}")
}

/// Where a working directory is, for a person to read: `devbox`, or `this machine`.
pub fn machine(cwd: &str) -> &str {
    split(cwd).map(|(host, _)| host).unwrap_or("this machine")
}

/// The directory itself, without the host it is on.
pub fn dir_of(cwd: &str) -> &str {
    split(cwd).map(|(_, dir)| dir).unwrap_or(cwd)
}

/// Whether moving from `cwd` to `path` would leave the machine the session is on.
/// Only the user does that (with /ssh), never a tool call.
pub fn crosses(cwd: &str, path: &str) -> bool {
    match (split(cwd), split(path.trim())) {
        (_, None) => false,
        (Some((here, _)), Some((there, _))) => here != there,
        (None, Some(_)) => true,
    }
}

/// A name a host can have here, and so a word that is safe to hand to ssh:
/// letters, digits, `.`, `_`, `-` and `@` (for `user@host`), not starting with `-`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// A path as the model wrote it, taken from the directory `dir` on the host.
/// `.` and `..` are worked out as written; a leading `~` is left for the host,
/// which knows where its home is.
pub fn resolve(dir: &str, path: &str) -> String {
    let path = path.trim();
    if path == "~" || path.starts_with("~/") {
        return path.to_string();
    }
    let full = if path.starts_with('/') { path.to_string() } else { format!("{dir}/{path}") };
    let mut parts: Vec<&str> = Vec::new();
    for part in full.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("/{}", parts.join("/"))
}

/// One word for the host's shell, whatever is in it.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// A path as one word for the host's shell, a leading `~` meaning its home.
pub fn word(path: &str) -> String {
    match path.strip_prefix('~') {
        Some("") => "\"$HOME\"".to_string(),
        Some(rest) if rest.starts_with('/') => format!("\"$HOME\"{}", quote(rest)),
        _ => quote(path),
    }
}

// ---- the agent's socket -------------------------------------------------------

/// The daemon may have been started by systemd, outside any login, and then
/// knows of no ssh agent. A client that asks for a host says which agent its
/// own terminal has, and that is the one used from then on.
static AGENT: Mutex<Option<String>> = Mutex::new(None);

fn agent_file(paths: &Paths) -> PathBuf {
    paths.runtime_dir.join("ssh-agent")
}

/// Take up the ssh agent a client's terminal has. Kept beside the daemon's
/// socket, so a restarted daemon still knows of it.
pub fn set_agent(paths: &Paths, sock: &str) {
    let sock = sock.trim();
    if sock.is_empty() || !std::path::Path::new(sock).exists() {
        return;
    }
    *AGENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(sock.to_string());
    let _ = std::fs::write(agent_file(paths), sock);
}

fn agent(paths: &Paths) -> Option<String> {
    let known = AGENT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    known
        .or_else(|| std::fs::read_to_string(agent_file(paths)).ok().map(|s| s.trim().to_string()))
        .filter(|sock| !sock.is_empty() && std::path::Path::new(sock).exists())
}

// ---- reaching a host ----------------------------------------------------------

/// How one host is reached: the program, and its arguments up to the command.
#[derive(Clone, Debug)]
pub struct Link {
    pub name: String,
    program: String,
    args: Vec<String>,
    agent: Option<String>,
}

/// What came of a command on a host.
#[derive(Debug)]
pub struct Output {
    /// None: stopped by a signal, here or there.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// It ran past its time, or was interrupted, and was stopped.
    pub cut: Option<Cut>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cut {
    TimedOut,
    Cancelled,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && self.cut.is_none()
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Whether ssh itself failed, before or instead of the command: it keeps 255 for that.
    pub fn unreached(&self) -> bool {
        self.code == Some(255)
    }

    /// Why it failed, in words: what the host or ssh said, and what to do about it where that is known.
    pub fn why(&self, host: &str) -> String {
        let said = self.stderr.trim();
        match self.cut {
            Some(Cut::TimedOut) => return format!("{host} did not answer in time"),
            Some(Cut::Cancelled) => return "interrupted".to_string(),
            None => {}
        }
        if !self.unreached() {
            return if said.is_empty() { format!("the command on {host} failed") } else { format!("on {host}: {said}") };
        }
        let hint = if said.contains("Permission denied") {
            " (narsil cannot type a password or a passphrase: the key has to be in your ssh agent, or named as the host's `identity`)"
        } else if said.contains("Host key verification failed") {
            " (connect once from a terminal with `ssh` to accept the host's key)"
        } else {
            ""
        };
        format!("could not reach {host} over ssh: {}{hint}", if said.is_empty() { "ssh gave no reason" } else { said })
    }
}

impl Link {
    /// The way to `name`: a host of `[ssh.hosts]`, or else whatever ssh itself
    /// makes of the name (a `Host` of ~/.ssh/config, an address, `user@host`).
    pub fn to(cfg: &Config, paths: &Paths, name: &str) -> Result<Link> {
        if !valid_name(name) {
            bail!("{name:?} is not a host name narsil can use (letters, digits, . _ - and @)");
        }
        let ssh = &cfg.ssh;
        let mut args: Vec<String> = Vec::new();
        let mut opt = |o: String| {
            args.push("-o".into());
            args.push(o);
        };
        // No terminal and nobody to answer: a question from ssh is a failure, at once.
        opt("BatchMode=yes".into());
        opt(format!("ConnectTimeout={}", ssh.connect_timeout_secs.max(1)));
        opt("ServerAliveInterval=15".into());
        opt("ServerAliveCountMax=3".into());
        // One connection carries every call, so each costs a round trip and not a handshake.
        let control = paths.runtime_dir.join("ssh-%C");
        if ssh.keep_alive_secs > 0 && control.as_os_str().len() + 38 <= CONTROL_PATH_ROOM {
            opt("ControlMaster=auto".into());
            opt(format!("ControlPath={}", control.display()));
            opt(format!("ControlPersist={}", ssh.keep_alive_secs));
        }
        let mut destination = name.to_string();
        if let Some(host) = ssh.hosts.get(name) {
            validate(name, host)?;
            for o in host.options.iter().filter(|o| !o.trim().is_empty()) {
                opt(o.trim().to_string());
            }
            if !host.host.is_empty() {
                destination = host.host.clone();
            }
            if !host.user.is_empty() {
                args.extend(["-l".to_string(), host.user.clone()]);
            }
            if host.port != 0 {
                args.extend(["-p".to_string(), host.port.to_string()]);
            }
            if !host.identity.is_empty() {
                args.extend(["-i".to_string(), crate::util::expand_tilde(&host.identity).to_string_lossy().into_owned()]);
            }
        }
        args.push("-T".into());
        args.push(destination);
        Ok(Link { name: name.to_string(), program: ssh.program.clone(), args, agent: agent(paths) })
    }

    /// The whole of what ssh is given for a script: the host's login shell,
    /// whichever it is, is asked only to hand the script to `sh`.
    fn argv(&self, script: &str) -> Vec<String> {
        let mut argv = self.args.clone();
        argv.push(format!("exec sh -c {}", quote(script)));
        argv
    }

    /// Run a script with the host's `sh`. `input` is what it reads; without
    /// one it reads nothing. It is stopped when `timeout` passes or `cancel` fires.
    pub async fn run(&self, script: &str, input: Option<&[u8]>, timeout: Duration, cancel: Option<&CancellationToken>) -> Result<Output> {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(self.argv(script))
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(sock) = &self.agent {
            cmd.env("SSH_AUTH_SOCK", sock);
        }
        let mut child = cmd.spawn().with_context(|| format!("starting {}", self.program))?;
        let out = Arc::new(Mutex::new(Vec::new()));
        let err = Arc::new(Mutex::new(Vec::new()));
        let readers = [
            capture(child.stdout.take().expect("piped stdout"), out.clone()),
            capture(child.stderr.take().expect("piped stderr"), err.clone()),
        ];
        let feed = match (child.stdin.take(), input) {
            (Some(mut stdin), Some(bytes)) => {
                let bytes = bytes.to_vec();
                Some(tokio::spawn(async move {
                    let _ = stdin.write_all(&bytes).await;
                    let _ = stdin.shutdown().await;
                }))
            }
            _ => None,
        };
        let never = CancellationToken::new();
        let cancel = cancel.unwrap_or(&never);
        let (code, cut) = tokio::select! {
            status = child.wait() => (status?.code(), None),
            _ = tokio::time::sleep(timeout) => (None, Some(Cut::TimedOut)),
            _ = cancel.cancelled() => (None, Some(Cut::Cancelled)),
        };
        if cut.is_some() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        if let Some(feed) = feed {
            feed.abort();
        }
        drain(readers).await;
        Ok(Output { code, stdout: take(&out), stderr: String::from_utf8_lossy(&take(&err)).into_owned(), cut })
    }

    /// Run the agent's command in `dir` on the host, as the local shell tool
    /// runs one here: no terminal, nothing to read, and stopped as a whole
    /// when its time is up or the run is interrupted. The command is stopped
    /// from the far end, by closing what the script there is listening to:
    /// killing ssh here would leave it running on the host.
    pub async fn shell(&self, dir: &str, command: &str, timeout: Duration, cancel: &CancellationToken) -> Result<Output> {
        let mut cmd = tokio::process::Command::new(&self.program);
        // The script goes down the line, not on a command line: the command would otherwise be in
        // the arguments of the shells that run it, and a `pkill -f pattern` in it would find them.
        let mut argv = self.args.clone();
        argv.push("exec sh".into());
        cmd.args(argv).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        if let Some(sock) = &self.agent {
            cmd.env("SSH_AUTH_SOCK", sock);
        }
        // Its own process group here too, so a ctrl-c in a terminal the daemon was started from does not reach it.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().with_context(|| format!("starting {}", self.program))?;
        // Held open, after the script, for as long as the command may run.
        let mut line = child.stdin.take();
        if let Some(stdin) = &mut line {
            let _ = stdin.write_all(shell_script(dir, command).as_bytes()).await;
            let _ = stdin.flush().await;
        }
        let out = Arc::new(Mutex::new(Vec::new()));
        let err = Arc::new(Mutex::new(Vec::new()));
        let readers = [
            capture(child.stdout.take().expect("piped stdout"), out.clone()),
            capture(child.stderr.take().expect("piped stderr"), err.clone()),
        ];
        let (mut code, cut) = tokio::select! {
            status = child.wait() => (status?.code(), None),
            _ = tokio::time::sleep(timeout) => (None, Some(Cut::TimedOut)),
            _ = cancel.cancelled() => (None, Some(Cut::Cancelled)),
        };
        if cut.is_some() {
            // The far end sees the line close, stops the command, and ssh ends of itself.
            drop(line);
            match tokio::time::timeout(Duration::from_secs(6), child.wait()).await {
                Ok(status) => code = status.ok().and_then(|s| s.code()),
                Err(_) => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                }
            }
        }
        drain(readers).await;
        Ok(Output { code, stdout: take(&out), stderr: String::from_utf8_lossy(&take(&err)).into_owned(), cut })
    }

    /// `run`, for the few places that are not async (the system prompt, a
    /// change of directory inside a tool call). Never on the UI's thread.
    pub fn run_blocking(&self, script: &str, timeout: Duration) -> Result<Output> {
        let work = || -> Result<Output> {
            let mut cmd = std::process::Command::new(&self.program);
            cmd.args(self.argv(script)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
            if let Some(sock) = &self.agent {
                cmd.env("SSH_AUTH_SOCK", sock);
            }
            let mut child = cmd.spawn().with_context(|| format!("starting {}", self.program))?;
            let read = |mut from: Box<dyn std::io::Read + Send>| {
                std::thread::spawn(move || {
                    let mut buf = Vec::new();
                    let _ = from.read_to_end(&mut buf);
                    buf
                })
            };
            let out = read(Box::new(child.stdout.take().expect("piped stdout")));
            let err = read(Box::new(child.stderr.take().expect("piped stderr")));
            let until = std::time::Instant::now() + timeout;
            let (code, cut) = loop {
                match child.try_wait()? {
                    Some(status) => break (status.code(), None),
                    None if std::time::Instant::now() >= until => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break (None, Some(Cut::TimedOut));
                    }
                    None => std::thread::sleep(Duration::from_millis(15)),
                }
            };
            Ok(Output {
                code,
                stdout: out.join().unwrap_or_default(),
                stderr: String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned(),
                cut,
            })
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) if rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(work),
            _ => work(),
        }
    }

    /// How long to give a short command: the time to connect, and a little to run.
    pub fn patience(cfg: &Config) -> Duration {
        Duration::from_secs(cfg.ssh.connect_timeout_secs.max(1) + 20)
    }
}

fn capture<R: AsyncRead + Unpin + Send + 'static>(mut reader: R, buf: Arc<Mutex<Vec<u8>>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = [0u8; 16384];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // Keep draining past the limit so the far end never blocks on a full pipe.
                    let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                    if b.len() < CAPTURE_LIMIT {
                        b.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
    })
}

/// The readers end when the pipes close. Something may hold them open (a
/// connection ssh keeps for the next call, a command left in the background),
/// so they are not waited on for long.
async fn drain(readers: [tokio::task::JoinHandle<()>; 2]) {
    for r in readers {
        let abort = r.abort_handle();
        if tokio::time::timeout(Duration::from_millis(600), r).await.is_err() {
            abort.abort();
        }
    }
}

fn take(buf: &Arc<Mutex<Vec<u8>>>) -> Vec<u8> {
    std::mem::take(&mut *buf.lock().unwrap_or_else(|e| e.into_inner()))
}

/// What the host's `sh` reads to run the agent's command: in `dir`, with bash
/// where the host has it, the command itself reading nothing, and with a
/// watcher beside it that stops it (its whole process group, where the host
/// has `setsid`) when the line from narsil closes. One compound command, so
/// that `sh` has read all of it before anything in it runs. The command
/// reaches its shell in the environment and is taken out of it there, as it
/// is on this machine (see `tools/shell.rs`).
// The group is killed without `--` before its number: dash takes `kill -TERM -- -123` for a
// bad number and busybox does the same with `-s TERM --`, while all of them take `kill -TERM -123`.
fn shell_script(dir: &str, command: &str) -> String {
    format!(
        "{{\n\
         cd -- {dir} || exit 1\n\
         export TERM=dumb NARSIL=1 GIT_TERMINAL_PROMPT=0 PAGER=cat\n\
         if command -v bash >/dev/null 2>&1; then s=bash; else s=sh; fi\n\
         if command -v setsid >/dev/null 2>&1; then own=setsid; else own=; fi\n\
         exec 3<&0\n\
         NARSIL_COMMAND={command} $own \"$s\" -c 'c=$NARSIL_COMMAND; unset NARSIL_COMMAND; eval \"$c\"' </dev/null 3<&- & p=$!\n\
         if [ -n \"$own\" ]; then g=-$p; else g=$p; fi\n\
         ( read -r _ <&3; kill -TERM \"$g\"; sleep 2; kill -KILL \"$g\" ) >/dev/null 2>&1 &\n\
         w=$!\n\
         wait \"$p\"; r=$?\n\
         kill \"$w\" 2>/dev/null\n\
         exit \"$r\"\n\
         }}\n",
        dir = word(dir),
        command = quote(command),
    )
}

// ---- what is on a host ----------------------------------------------------------

/// What a host said about itself and about one directory on it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Probe {
    /// The directory, as the host names it with links resolved.
    pub dir: String,
    /// `uname -sm`: the kernel and the machine, such as `Linux aarch64`.
    pub system: String,
    /// The distribution's name, where the host says.
    pub os: String,
    pub user: String,
    pub hostname: String,
    pub bash: bool,
    pub rg: bool,
    pub git: bool,
    /// The git repository the directory is in, if any.
    pub git_root: String,
}

impl Probe {
    /// One line on the host, for the user: who, where, what it runs.
    pub fn line(&self) -> String {
        let mut parts = Vec::new();
        if !self.user.is_empty() || !self.hostname.is_empty() {
            parts.push(format!("{}@{}", self.user, self.hostname));
        }
        let system = if self.os.is_empty() { self.system.clone() } else { format!("{} ({})", self.os, self.system) };
        if !system.trim().is_empty() {
            parts.push(system);
        }
        let missing: Vec<&str> = [("bash", self.bash), ("git", self.git), ("ripgrep", self.rg)].iter().filter(|(_, has)| !has).map(|(n, _)| *n).collect();
        if !missing.is_empty() {
            parts.push(format!("no {}", missing.join(", ")));
        }
        parts.join(" · ")
    }
}

/// The script that asks a host about itself and `dir` (its home when empty),
/// one `key=value` to a line. With `create`, the directory is made first.
fn probe_script(dir: &str, create: bool) -> String {
    let go = match (dir.is_empty(), create) {
        (true, _) => "cd || exit 1".to_string(),
        (false, false) => format!("cd -- {} || exit 1", word(dir)),
        (false, true) => format!("mkdir -p -- {d} && cd -- {d} || exit 1", d = word(dir)),
    };
    format!(
        "{go}\n\
         printf 'dir=%s\\n' \"$(pwd -P)\"\n\
         printf 'system=%s\\n' \"$(uname -sm 2>/dev/null)\"\n\
         printf 'os=%s\\n' \"$(sed -n 's/^PRETTY_NAME=//p' /etc/os-release 2>/dev/null | tr -d '\"')\"\n\
         printf 'user=%s\\n' \"$(id -un 2>/dev/null)\"\n\
         printf 'hostname=%s\\n' \"$(hostname 2>/dev/null || uname -n 2>/dev/null)\"\n\
         for t in bash rg git; do command -v \"$t\" >/dev/null 2>&1 && printf 'has=%s\\n' \"$t\"; done\n\
         r=$(git rev-parse --show-toplevel 2>/dev/null) && printf 'git=%s\\n' \"$r\"\n\
         true"
    )
}

fn read_probe(text: &str) -> Result<Probe> {
    let mut probe = Probe::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim().to_string();
        match key {
            "dir" => probe.dir = value,
            "system" => probe.system = value,
            "os" => probe.os = value,
            "user" => probe.user = value,
            "hostname" => probe.hostname = value,
            "git" => probe.git_root = value,
            "has" => match value.as_str() {
                "bash" => probe.bash = true,
                "rg" => probe.rg = true,
                "git" => probe.git = true,
                _ => {}
            },
            _ => {}
        }
    }
    if !probe.dir.starts_with('/') {
        bail!("the host did not say which directory it is in");
    }
    Ok(probe)
}

/// Reach a host and look at `dir` there (its home when empty).
pub async fn probe(link: &Link, cfg: &Config, dir: &str) -> Result<Probe> {
    let out = link.run(&probe_script(dir, false), None, Link::patience(cfg), None).await?;
    if !out.ok() {
        bail!(out.why(&link.name));
    }
    read_probe(&out.text())
}

/// The same, where there is no awaiting; `create` makes the directory if it is not there.
pub fn probe_blocking(link: &Link, cfg: &Config, dir: &str, create: bool) -> Result<Probe> {
    let out = link.run_blocking(&probe_script(dir, create), Link::patience(cfg))?;
    if !out.ok() {
        bail!(out.why(&link.name));
    }
    read_probe(&out.text())
}

/// What a system prompt needs of a place on another machine: the host, and
/// the project's instruction files from the directory up, outermost first.
pub fn survey(cfg: &Config, paths: &Paths, host: &str, dir: &str) -> Result<(Probe, Vec<(String, String)>)> {
    let link = Link::to(cfg, paths, host)?;
    let names: Vec<String> = cfg.context.project_files.iter().filter(|n| !n.trim().is_empty() && !n.contains('/')).map(|n| quote(n)).collect();
    let mut script = probe_script(dir, false);
    if !names.is_empty() {
        // Each file after a line of its own that names it, behind a byte no instruction file holds.
        script.push_str(&format!(
            "\nd=$(pwd -P); while :; do for n in {}; do f=\"${{d%/}}/$n\"; [ -f \"$f\" ] && [ -r \"$f\" ] && {{ printf '\\036%s\\n' \"$f\"; head -c 65536 \"$f\"; }}; done; \
             [ \"$d\" = / ] && break; d=$(dirname \"$d\"); done\ntrue",
            names.join(" ")
        ));
    }
    let out = link.run_blocking(&script, Link::patience(cfg))?;
    if !out.ok() {
        bail!(out.why(host));
    }
    let text = out.text();
    let mut parts = text.split('\u{1e}');
    let probe = read_probe(parts.next().unwrap_or_default())?;
    let mut files: Vec<(String, String)> = parts
        .filter_map(|part| part.split_once('\n'))
        .filter(|(_, body)| !body.trim().is_empty())
        .map(|(name, body)| (name.trim().to_string(), body.to_string()))
        .collect();
    files.reverse();
    Ok((probe, files))
}

// ---- the hosts there are ---------------------------------------------------------

/// A host as the /ssh window lists it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Listed {
    pub name: String,
    /// Where it is, as far as narsil knows: `alex@10.0.0.5:2222`, or where ssh will look it up.
    pub target: String,
    /// The directory a session starts in there; empty for its home.
    pub dir: String,
    /// In config.toml, and so narsil's to change; otherwise a `Host` of ~/.ssh/config.
    pub configured: bool,
}

/// What can be said of a host in a few words, such as `alex@10.0.0.5:2222`.
pub fn target(name: &str, host: &SshHost) -> String {
    let mut s = String::new();
    if !host.user.is_empty() {
        s.push_str(&format!("{}@", host.user));
    }
    s.push_str(if host.host.is_empty() { name } else { &host.host });
    if host.port != 0 {
        s.push_str(&format!(":{}", host.port));
    }
    s
}

/// The hosts of config.toml, then the `Host`s of ~/.ssh/config that are not among them.
pub fn hosts(cfg: &Config) -> Vec<Listed> {
    let mut all: Vec<Listed> = cfg
        .ssh
        .hosts
        .iter()
        .map(|(name, host)| Listed { name: name.clone(), target: target(name, host), dir: host.dir.clone(), configured: true })
        .collect();
    let file = crate::util::home().join(".ssh/config");
    for name in aliases(&std::fs::read_to_string(file).unwrap_or_default()) {
        if !all.iter().any(|h| h.name == name) {
            all.push(Listed { name, target: "~/.ssh/config".into(), dir: String::new(), configured: false });
        }
    }
    all
}

/// The names an ssh config gives hosts: every `Host` that is a plain name, not a pattern.
fn aliases(config: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in config.lines() {
        let mut words = line.split(|c: char| c.is_whitespace() || c == '=').filter(|w| !w.is_empty());
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("host")) {
            continue;
        }
        for name in words.take_while(|w| !w.starts_with('#')) {
            if valid_name(name) && !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// Whether a host may be kept in config.toml under this name.
pub fn validate(name: &str, host: &SshHost) -> Result<()> {
    if !valid_name(name) || name.contains('@') {
        bail!("{name:?} cannot be a host's name here: use letters, digits, . _ and -");
    }
    let address = |a: &str| !a.starts_with('-') && a.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '%'));
    if !host.host.is_empty() && !address(&host.host) {
        bail!("{:?} is not an address or a host name", host.host);
    }
    if !host.user.is_empty() && !valid_name(&host.user) {
        bail!("{:?} is not a user name", host.user);
    }
    if !host.dir.is_empty() && !host.dir.starts_with('/') && host.dir != "~" && !host.dir.starts_with("~/") {
        bail!("the directory has to be a full path on the host, or start with ~/ (not {:?})", host.dir);
    }
    if let Some(bad) = host.options.iter().find(|o| !o.contains('=') || o.trim().starts_with('-')) {
        bail!("an ssh option is written Name=value, not {bad:?}");
    }
    Ok(())
}

/// A host as typed in the /ssh window: `name [user@]address[:port] [directory]`.
/// With the name alone, ssh looks it up itself (a `Host` of ~/.ssh/config, or a host of that name).
pub fn parse_host(text: &str) -> Result<(String, SshHost)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let (name, rest) = words.split_first().ok_or_else(|| anyhow!("type a name first"))?;
    let mut host = SshHost::default();
    let mut rest = rest.iter();
    let mut next = rest.next();
    if let Some(at) = next.filter(|w| !w.starts_with('/') && !w.starts_with('~')) {
        let (user, address) = at.rsplit_once('@').unwrap_or(("", at));
        host.user = user.to_string();
        match address.rsplit_once(':') {
            Some((a, port)) if !a.contains(':') => {
                host.port = port.parse().map_err(|_| anyhow!("{port:?} is not a port"))?;
                host.host = a.to_string();
            }
            _ => host.host = address.to_string(),
        }
        next = rest.next();
    }
    if let Some(dir) = next {
        host.dir = dir.to_string();
        next = rest.next();
    }
    if let Some(extra) = next {
        bail!("nothing is expected after the directory (found {extra:?}); a key file and ssh options go in config.toml");
    }
    if host.host == *name {
        host.host.clear();
    }
    validate(name, &host)?;
    Ok((name.to_string(), host))
}

/// The line `parse_host` reads back to this host: what is put in the window to change one.
pub fn unparse_host(name: &str, host: &SshHost) -> String {
    let mut s = format!("{name} {}", target(name, host));
    if !host.dir.is_empty() {
        s.push_str(&format!(" {}", host.dir));
    }
    s
}

/// The place a session starts in on a host, checked there: the host's home, or
/// `dir`, or the directory config.toml gives the host.
pub async fn open(cfg: &Config, paths: &Paths, host: &str, dir: &str) -> Result<(String, Probe)> {
    let link = Link::to(cfg, paths, host)?;
    let dir = match dir.trim() {
        "" => cfg.ssh.hosts.get(host).map(|h| h.dir.clone()).unwrap_or_default(),
        given => given.to_string(),
    };
    let probe = probe(&link, cfg, &dir).await?;
    Ok((join(host, &probe.dir), probe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_working_directory_says_which_machine_it_is_on() {
        assert_eq!(split("devbox:/srv/app"), Some(("devbox", "/srv/app")));
        assert_eq!(split("alex@10.0.0.5:/"), Some(("alex@10.0.0.5", "/")));
        assert_eq!(split("/home/me/app"), None);
        assert_eq!(split("/odd:/dir"), None, "a local directory may have a colon in it");
        assert_eq!(split("devbox:relative"), None);
        assert_eq!(split("-oProxyCommand=x:/"), None, "never a word ssh would read as an option");
        assert_eq!(join("devbox", "/srv"), "devbox:/srv");
        assert_eq!(machine("devbox:/srv"), "devbox");
        assert_eq!(machine("/srv"), "this machine");
        // The place survives being handled as a path, which collapses doubled slashes.
        let as_path = std::path::Path::new("devbox:/srv/app").components().collect::<std::path::PathBuf>();
        assert_eq!(split(&as_path.to_string_lossy()), Some(("devbox", "/srv/app")));
    }

    #[test]
    fn only_the_user_moves_a_session_between_machines() {
        assert!(!crosses("/home/me", "../you"));
        assert!(crosses("/home/me", "devbox:/srv"));
        assert!(!crosses("devbox:/srv", "/etc"), "a plain path stays on the host the session is on");
        assert!(!crosses("devbox:/srv", "devbox:/etc"));
        assert!(crosses("devbox:/srv", "other:/etc"));
    }

    #[test]
    fn paths_are_worked_out_on_the_far_side() {
        assert_eq!(resolve("/srv/app", "src/main.rs"), "/srv/app/src/main.rs");
        assert_eq!(resolve("/srv/app", "../other/./x"), "/srv/other/x");
        assert_eq!(resolve("/srv/app", "/etc/hosts"), "/etc/hosts");
        assert_eq!(resolve("/srv/app", "../../../.."), "/");
        assert_eq!(resolve("/srv/app", "~/notes"), "~/notes");
        assert_eq!(word("/srv/it's here"), "'/srv/it'\\''s here'");
        assert_eq!(word("~"), "\"$HOME\"");
        assert_eq!(word("~/my notes"), "\"$HOME\"'/my notes'");
        assert_eq!(word("~user"), "'~user'", "only the session's own home is worked out");
    }

    #[test]
    fn a_host_is_reached_as_config_says() {
        let paths = Paths { config_dir: "/c".into(), data_dir: "/d".into(), state_dir: "/s".into(), runtime_dir: "/run/user/1000/narsil".into() };
        let mut cfg = Config::default();
        cfg.ssh.hosts.insert(
            "devbox".into(),
            SshHost { host: "10.0.0.5".into(), user: "alex".into(), port: 2222, options: vec!["ProxyJump=bastion".into()], ..Default::default() },
        );
        let link = Link::to(&cfg, &paths, "devbox").unwrap();
        let args = link.args.join(" ");
        assert!(args.contains("-o BatchMode=yes"), "{args}");
        assert!(args.contains("-o ControlPath=/run/user/1000/narsil/ssh-%C"), "{args}");
        assert!(args.contains("-o ProxyJump=bastion -l alex -p 2222 -T 10.0.0.5"), "{args}");
        // A name config.toml does not have is ssh's to look up.
        let plain = Link::to(&cfg, &paths, "build").unwrap();
        assert!(plain.args.join(" ").ends_with("-T build"));
        assert!(Link::to(&cfg, &paths, "-oProxyCommand=evil").is_err());
        // Where the socket's path would be too long for one, each call connects for itself.
        let deep = Paths { runtime_dir: format!("/{}", "x".repeat(90)).into(), ..paths.clone() };
        assert!(!Link::to(&cfg, &deep, "devbox").unwrap().args.join(" ").contains("ControlPath"));
        cfg.ssh.keep_alive_secs = 0;
        assert!(!Link::to(&cfg, &paths, "devbox").unwrap().args.join(" ").contains("ControlMaster"));
        // The script reaches the host's sh as one word, whatever the login shell there is.
        assert_eq!(plain.argv("echo 'hi'").last().unwrap(), "exec sh -c 'echo '\\''hi'\\'''");
    }

    #[test]
    fn a_host_is_typed_as_a_name_an_address_and_a_directory() {
        let (name, h) = parse_host("devbox alex@10.0.0.5:2222 /srv/app").unwrap();
        assert_eq!((name.as_str(), h.user.as_str(), h.host.as_str(), h.port, h.dir.as_str()), ("devbox", "alex", "10.0.0.5", 2222, "/srv/app"));
        assert_eq!(unparse_host(&name, &h), "devbox alex@10.0.0.5:2222 /srv/app");
        let (name, h) = parse_host("build").unwrap();
        assert_eq!((name.as_str(), h), ("build", SshHost::default()));
        assert_eq!(target("build", &SshHost::default()), "build");
        let (_, h) = parse_host("build ~/work").unwrap();
        assert_eq!((h.host.as_str(), h.dir.as_str()), ("", "~/work"));
        let (_, h) = parse_host("build build.example").unwrap();
        assert_eq!(h.host, "build.example");
        assert!(parse_host("").is_err());
        assert!(parse_host("bad/name host").is_err());
        assert!(parse_host("x host:notaport").is_err());
        assert!(parse_host("x host relative/dir").unwrap_err().to_string().contains("full path"));
        assert!(parse_host("x host /dir extra").is_err());
        assert!(parse_host("x -oProxyCommand=evil").is_err());
    }

    #[test]
    fn the_names_in_an_ssh_config_are_offered() {
        let config = "# mine\nHost devbox build-1\n  HostName 10.0.0.5\nhost=staging\nHost *.internal !bastion\nHost *\n  User me\nMatch host x\n";
        assert_eq!(aliases(config), ["devbox", "build-1", "staging"]);
    }

    #[test]
    fn what_a_host_says_of_itself_is_read() {
        let p = read_probe("dir=/srv/app\nsystem=Linux aarch64\nos=Debian GNU/Linux 12 (bookworm)\nuser=alex\nhostname=devbox\nhas=bash\nhas=git\ngit=/srv/app\n").unwrap();
        assert_eq!((p.dir.as_str(), p.bash, p.rg, p.git, p.git_root.as_str()), ("/srv/app", true, false, true, "/srv/app"));
        assert_eq!(p.line(), "alex@devbox · Debian GNU/Linux 12 (bookworm) (Linux aarch64) · no ripgrep");
        assert!(read_probe("motd: welcome\n").is_err());
        let why = Output { code: Some(255), stdout: vec![], stderr: "alex@devbox: Permission denied (publickey).\n".into(), cut: None }.why("devbox");
        assert!(why.starts_with("could not reach devbox over ssh: alex@devbox: Permission denied") && why.contains("ssh agent"), "{why}");
        let why = Output { code: Some(1), stdout: vec![], stderr: "sh: 1: cd: can't cd to /nope\n".into(), cut: None }.why("devbox");
        assert_eq!(why, "on devbox: sh: 1: cd: can't cd to /nope");
    }
}
