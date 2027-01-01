//! narsil: a persistent, provider-agnostic agent harness.


use std::io::{IsTerminal, Read, Write};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Parser, Subcommand};

use crate::VERSION;
use crate::{attach, client, config, context, daemon, doctor, mcp, memory, pack, phone, proto, remote, runview, secrets, service, setup, store, telemetry, tools, tui, types, update, usage, util, work};
use crate::client::Conn;
use crate::config::{Config, Paths};
use crate::proto::{Command, Event};
use crate::store::{Session, Store};
use crate::types::{Block, MsgKind, Role};
use crate::util::{first_line, fmt_age, fmt_tokens};


#[derive(Parser)]
#[command(name = "narsil", version = VERSION, about = "A persistent agent harness: TUI, daemon, unified memory, autonomous goals")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Continue the most recent session started in this directory
    #[arg(short = 'c', long = "continue")]
    cont: bool,
    /// Open a specific session (id or unique prefix)
    #[arg(short, long)]
    session: Option<String>,
    /// Work on another machine over SSH: a host of `narsil ssh list`, with `:/directory` after it to start somewhere other than its home
    #[arg(long, value_name = "HOST[:DIR]")]
    ssh: Option<String>,
    /// Open narsil in a window of its own instead of in the terminal
    #[arg(long)]
    ui: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Configure the model backend, credentials, permissions and sudo
    Setup(SetupArgs),
    /// Start the background daemon
    Start,
    /// Stop the daemon; unfinished work resumes on the next start
    Stop,
    /// Stop and start the daemon (picks up config changes)
    Restart,
    /// Show whether the daemon is running and what it is doing
    Status,
    /// Update narsil the way it was installed (Homebrew, cargo, or a downloaded binary) and restart the daemon
    Update {
        /// Say whether there is a newer release, and change nothing
        #[arg(long)]
        check: bool,
        /// Update the program but leave the running daemon as it is
        #[arg(long)]
        no_restart: bool,
    },
    /// Run the daemon in the foreground (used by `start` and the service)
    #[command(hide = true)]
    Daemon,
    /// Open narsil in a window of its own (the desktop application)
    Ui {
        #[arg(short = 'c', long = "continue")]
        cont: bool,
        #[arg(short, long)]
        session: Option<String>,
        /// Put narsil among the desktop's applications, to be opened from its icon, and open nothing
        #[arg(long, conflicts_with = "uninstall")]
        install: bool,
        /// Take narsil out of the desktop's applications again
        #[arg(long)]
        uninstall: bool,
    },
    /// Open the TUI (the default when no command is given)
    Chat {
        #[arg(short = 'c', long = "continue")]
        cont: bool,
        #[arg(short, long)]
        session: Option<String>,
    },
    /// Resume a past session: by id, or pick from a list
    Resume { id: Option<String> },
    /// Send one prompt and print the reply, without the TUI
    Run(RunArgs),
    /// List and manage sessions
    Sessions {
        #[command(subcommand)]
        cmd: Option<SessionsCmd>,
    },
    /// Goals the agent works on unattended until they are done
    Goal {
        #[command(subcommand)]
        cmd: GoalCmd,
    },
    /// Durable memory shared by all sessions
    Memory {
        #[command(subcommand)]
        cmd: MemoryCmd,
    },
    /// MCP servers whose tools sessions can use (Notion, or any other)
    Mcp {
        #[command(subcommand)]
        cmd: Option<McpCmd>,
    },
    /// Machines a session can work on over SSH, with nothing of narsil's installed on them
    Ssh {
        #[command(subcommand)]
        cmd: Option<SshCmd>,
    },
    /// The narsil app on a phone: let it in over your tailnet, pair one, see who is paired
    Phone {
        #[command(subcommand)]
        cmd: Option<PhoneCmd>,
    },
    /// Packs: your organisation's own tools, slash commands and context, from a git repository
    Pack {
        #[command(subcommand)]
        cmd: Option<PackCmd>,
    },
    /// Show where the configuration lives, print it, or open it in $EDITOR
    Config {
        #[command(subcommand)]
        cmd: Option<ConfigCmd>,
    },
    /// Check configuration, backend connectivity, the daemon and sudo
    Doctor,
    /// Show this directory's work: what is done, in progress, ready, blocked or waiting on you
    Work {
        /// An item's title, to print that item in full
        item: Vec<String>,
        /// Drop what is unfinished in this directory's plan (what was done stays on record)
        #[arg(long)]
        clear: bool,
    },
    /// Show the tree of what a session or goal did: each decision, the actions it led to, and the time they took
    Trace {
        /// A session or goal id (default: whatever ran most recently)
        id: Option<String>,
        /// A flat list in time order instead of the tree
        #[arg(long)]
        timeline: bool,
        /// Write a flamegraph of where the time went to this SVG file
        #[arg(long, value_name = "FILE")]
        flamegraph: Option<String>,
        /// Write a Chrome trace (open it at ui.perfetto.dev) to this file
        #[arg(long, value_name = "FILE")]
        chrome: Option<String>,
        /// Print folded stacks, the input other flamegraph tools take
        #[arg(long)]
        folded: bool,
        /// Print the recorded spans as JSON
        #[arg(long)]
        json: bool,
    },
    /// Tokens a session and its subagents used: in and out, cached, by request and by model
    Usage {
        /// A session or goal id (default: whatever used a model most recently)
        id: Option<String>,
        /// The numbers for a program to read
        #[arg(long)]
        json: bool,
    },
    /// Totals over a period: time and tokens per model, time and failures per tool
    Stats {
        /// How far back to look, e.g. 30m, 24h, 7d
        #[arg(long, default_value = "24h")]
        since: String,
    },
    /// Show the daemon log
    Logs {
        #[arg(short, long)]
        follow: bool,
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: usize,
        /// Only the lines of this session (with its subagents) or goal, by id
        #[arg(short, long, value_name = "ID")]
        session: Option<String>,
    },
    /// Run the daemon under systemd (launchd on macOS): restart after crashes, start at login
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
}

#[derive(Args)]
struct SetupArgs {
    /// Backend preset: anthropic, openai, gemini, openrouter, deepseek, mistral, groq, xai, local, custom
    #[arg(long)]
    provider: Option<String>,
    /// Name for the [providers.*] entry (default: the preset name)
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    base_url: Option<String>,
    /// Environment variable that holds the API key
    #[arg(long)]
    api_key_env: Option<String>,
    #[arg(long)]
    model: Option<String>,
    /// Do not prompt; take everything from flags and existing config
    #[arg(short, long)]
    yes: bool,
    /// Skip the test request to the backend
    #[arg(long)]
    no_test: bool,
    /// Obsidian vault to integrate with (a folder path), or `none` to turn it off
    #[arg(long)]
    obsidian: Option<String>,
    /// Leave a running daemon on its old settings (`narsil restart` puts it on the new ones)
    #[arg(long)]
    no_restart: bool,
}

#[derive(Args)]
struct RunArgs {
    /// The prompt (read from stdin when omitted)
    prompt: Vec<String>,
    /// Continue an existing session instead of starting a new one
    #[arg(short, long)]
    session: Option<String>,
    /// With --session and no prompt: pick the session up where it stopped
    #[arg(long = "continue")]
    resume: bool,
    /// Run tools without asking for approval
    #[arg(long)]
    auto: bool,
    /// Working directory for the session (default: the current directory)
    #[arg(long)]
    cwd: Option<String>,
    /// Work on another machine over SSH: a host, with `:/directory` after it to start somewhere other than its home
    #[arg(long, value_name = "HOST[:DIR]", conflicts_with = "cwd")]
    ssh: Option<String>,
    /// provider/model-id for this session
    #[arg(long)]
    model: Option<String>,
}

#[derive(Subcommand)]
enum SessionsCmd {
    /// List sessions, most recent first
    List {
        /// Include subagent sessions
        #[arg(short, long)]
        all: bool,
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: i64,
    },
    /// Find the sessions in which something was said, by you or by the agent
    Find {
        /// The words to look for: a session is found when one message has them all
        #[arg(required = true)]
        words: Vec<String>,
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },
    /// Print a session's transcript
    Show { id: String },
    /// Delete a session and its subagents
    Rm { id: String },
    /// Hand a session (or a goal's) to another model: at once, or at its next step if it is at work
    Model {
        /// A session or goal id
        id: String,
        /// provider/model-id
        model: String,
    },
}

#[derive(Subcommand)]
enum GoalCmd {
    /// Start working on an objective, unattended
    Add {
        objective: Vec<String>,
        /// Directory to work in (default: the current directory)
        #[arg(long)]
        dir: Option<String>,
        /// Work on another machine over SSH: a host, with `:/directory` after it to start somewhere other than its home
        #[arg(long, value_name = "HOST[:DIR]", conflicts_with = "dir")]
        ssh: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    /// List open goals
    List {
        /// Include completed and cancelled goals
        #[arg(short, long)]
        all: bool,
    },
    /// Show a goal's status and progress journal
    Show { id: String },
    Pause { id: String },
    Resume { id: String },
    Cancel { id: String },
    /// Say how long a goal may work: 30m, 2h, 5t (turns from here), or none (until you stop it).
    /// A paused goal is set going again.
    Limit { id: String, limit: String },
}

#[derive(Subcommand)]
enum MemoryCmd {
    /// List entries (global and this project by default)
    List {
        /// Every scope, including other projects and task notes
        #[arg(short, long)]
        all: bool,
    },
    /// Add an entry
    Add {
        text: Vec<String>,
        #[arg(long)]
        title: Option<String>,
        /// Scope it to the current project instead of global
        #[arg(long)]
        project: bool,
        #[arg(long, default_value = "user")]
        kind: String,
    },
    Search { query: Vec<String> },
    /// Forget an entry and remove its note (the id is the # shown by `list`)
    Rm { id: i64 },
    /// Show where the memory notes are, and bring the index up to date with them
    Sync,
    /// Write every entry out again, for when the memory folder was lost
    Restore,
}

#[derive(Subcommand)]
enum PackCmd {
    /// List the packs added, what each brings, and whether it is in use
    List,
    /// Add a pack: clone it, show what it will run, and ask before trusting it
    Add {
        /// A git url, `owner/repo` on GitHub (cloned over SSH), or a path
        source: String,
        /// A branch, tag or commit to add instead of the default branch
        #[arg(long)]
        rev: Option<String>,
        /// Trust it without asking
        #[arg(long)]
        yes: bool,
    },
    /// Bring packs up to date: show what changed and ask before trusting it
    Update {
        /// One pack; all of them when left out
        name: Option<String>,
        /// A branch, tag or commit to move to instead of the default branch
        #[arg(long)]
        rev: Option<String>,
        /// Trust the new version without asking
        #[arg(long)]
        yes: bool,
    },
    /// Remove a pack and its clone
    #[command(alias = "rm")]
    Remove { name: String },
    /// Use a pack again
    Enable { name: String },
    /// Stop using a pack, keeping it
    Disable { name: String },
}

#[derive(Subcommand)]
enum PhoneCmd {
    /// Whether phones can connect, and which are paired
    Status,
    /// Let paired phones connect, and have tailscale put narsil on your tailnet
    On {
        /// Do not touch tailscale: print the command that would be run
        #[arg(long)]
        no_serve: bool,
    },
    /// Let none connect. Those that are paired stay so
    Off,
    /// Show a QR code for the app to pair with. It works once, for five minutes
    Pair {
        /// This machine's address, in place of its name on the tailnet
        #[arg(long)]
        host: Option<String>,
    },
    /// Forget a phone, by its name or id: it is cut off at once and cannot come back
    Forget { phone: String },
}

#[derive(Subcommand)]
enum SshCmd {
    /// List the hosts: those kept in config.toml, then the `Host`s of ~/.ssh/config
    List,
    /// Keep a host in config.toml: `add devbox alex@10.0.0.5:2222 /srv/app`, or `add devbox` for a `Host` ssh already knows
    Add {
        /// What to call it
        name: String,
        /// `[user@]address[:port]`. Default: the name, looked up by ssh itself
        address: Option<String>,
        /// The directory sessions start in there. Default: its home
        #[arg(long)]
        dir: Option<String>,
        /// A private key file to sign in with
        #[arg(long, value_name = "FILE")]
        identity: Option<String>,
        /// An extra ssh option, as Name=value (repeat for more)
        #[arg(short = 'o', long = "option", value_name = "NAME=VALUE")]
        options: Vec<String>,
    },
    /// Take a host out of config.toml
    #[command(alias = "remove")]
    Rm { name: String },
    /// Reach a host and say what is there
    Test {
        /// The host, with `:/directory` after it to look at one
        host: String,
    },
}

#[derive(Subcommand)]
enum McpCmd {
    /// List servers: whether each is connected and signed in, and how many tools it offers
    List,
    /// Add a server: `add notion`, `add gmail`, `add <name> <url>`, or `add <name> -- <command> [args...]`
    Add {
        /// What to call it; its tools reach sessions as mcp__<name>__<tool>
        name: String,
        /// A remote server's url (Streamable HTTP). `notion` and `gmail` need none
        url: Option<String>,
        /// A local server's command and its arguments, after `--`
        #[arg(last = true, value_name = "COMMAND")]
        command: Vec<String>,
        /// An environment variable for a local server (repeatable)
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// An HTTP header for a remote server (repeatable)
        #[arg(long = "header", value_name = "NAME: VALUE")]
        headers: Vec<String>,
        /// Environment variable (of the daemon) holding a bearer token, instead of signing in
        #[arg(long, value_name = "VAR")]
        bearer_env: Option<String>,
        /// Offer sessions only this tool of the server's (repeatable; default: all)
        #[arg(long = "tool", value_name = "TOOL")]
        tools: Vec<String>,
        /// Add it without trying to reach it first
        #[arg(long)]
        no_check: bool,
    },
    /// Remove a server, with its sign-in
    Rm { name: String },
    /// Offer a server's tools to sessions again
    Enable { name: String },
    /// Stop offering a server's tools, keeping its configuration and sign-in
    Disable { name: String },
    /// Sign in to a remote server in the browser
    Login {
        name: String,
        /// Sign in with a client of your own: the JSON file Google Cloud offers to download for an
        /// OAuth client (Desktop app). Kept with the sign-in, so it is given once
        #[arg(long, value_name = "FILE", conflicts_with = "client_id")]
        client_file: Option<std::path::PathBuf>,
        /// Sign in with a client of your own, by its id (with --client-secret if it has one)
        #[arg(long, value_name = "ID")]
        client_id: Option<String>,
        /// The secret of the client given with --client-id
        #[arg(long, value_name = "SECRET", requires = "client_id")]
        client_secret: Option<String>,
    },
    /// Forget the sign-in for a server
    Logout { name: String },
    /// Connect to a server and list its tools (this also refreshes what sessions are offered)
    Tools { name: String },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the paths of every file narsil reads
    Path,
    /// Print config.toml
    Show,
    /// Open a file in $EDITOR: config (default), soul, or agents
    Edit { which: Option<String> },
}

#[derive(Subcommand)]
enum ServiceCmd {
    Install,
    Uninstall,
}

/// The `narsil` command: what `main` runs.
pub fn main() {
    let cli = Cli::parse();
    // The window runs its own event loop, on this thread, in place of everything below.
    if let Some(window) = wants_window(&cli) {
        if let Err(e) = open_window(window) {
            eprintln!("narsil: {e:#}");
            // Started from an icon there is nobody to read that: it is said in a window.
            #[cfg(feature = "desktop")]
            if !std::io::stderr().is_terminal() && !std::io::stdin().is_terminal() {
                crate::desktop::tell(&format!("{e:#}"));
            }
            std::process::exit(1);
        }
        return;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("narsil: could not start the async runtime: {e}");
            std::process::exit(1);
        }
    };
    let result = runtime.block_on(dispatch(cli));
    // Background tasks (spawned commands, readers) must not keep the process alive.
    runtime.shutdown_background();
    if let Err(e) = result {
        eprintln!("narsil: {e:#}");
        std::process::exit(1);
    }
}

/// What was asked of the window: which session to open in it, or, in place of
/// opening it, to put narsil among the desktop's applications or take it out.
struct Window {
    session: Option<String>,
    cont: bool,
    install: bool,
    uninstall: bool,
}

/// Whether this run is for the window: `narsil ui`, `narsil --ui`, or the
/// application started from its icon, which is given no arguments and has no
/// terminal to draw a TUI in.
fn wants_window(cli: &Cli) -> Option<Window> {
    match &cli.cmd {
        Some(Cmd::Ui { cont, session, install, uninstall }) => {
            Some(Window { session: session.clone().or_else(|| cli.session.clone()), cont: *cont || cli.cont, install: *install, uninstall: *uninstall })
        }
        None if cli.ui || started_from_an_icon() || named_for_the_window() => Some(Window { session: cli.session.clone(), cont: cli.cont, install: false, uninstall: false }),
        _ => None,
    }
}

/// A Mac application is run from inside its bundle, by the Finder or the Dock,
/// and with no terminal. The same program run by name in a terminal is the
/// TUI, though it is the one inside the bundle.
fn started_from_an_icon() -> bool {
    cfg!(all(feature = "desktop", target_os = "macos"))
        && !std::io::stdout().is_terminal()
        && !std::io::stdin().is_terminal()
        && std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"))
}

/// `narsil-desktop` is the desktop build under its own name: asked for nothing
/// else, it opens the window.
fn named_for_the_window() -> bool {
    cfg!(feature = "desktop") && std::env::args_os().next().is_some_and(|arg0| std::path::Path::new(&arg0).file_name().is_some_and(|name| name == "narsil-desktop"))
}

#[cfg(feature = "desktop")]
fn open_window(window: Window) -> Result<()> {
    if window.install || window.uninstall {
        println!("{}", if window.install { crate::desktop::install::install()? } else { crate::desktop::install::uninstall()? });
        return Ok(());
    }
    // Not set up yet is no reason to stay shut: the window asks what `narsil setup` would.
    // A config.toml that cannot be read is, and is said rather than written over.
    Config::load(&Paths::resolve())?;
    // Started from an icon there is no directory to speak of: home is where it works.
    let here = cwd().ok().filter(|dir| dir != "/").or_else(|| std::env::var("HOME").ok()).unwrap_or_else(|| "/".into());
    crate::desktop::run(crate::desktop::Open { cwd: here, session: window.session, cont: window.cont })
}

/// This build has no window in it. The desktop build is the same program with
/// one: if it is installed, it is started in this one's place.
#[cfg(not(feature = "desktop"))]
fn open_window(window: Window) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let home = std::env::var("HOME").unwrap_or_default();
    // Beside this program as it is on the disk: Homebrew's `narsil` is a link into the folder that holds both.
    // (Never this program itself, under that name: it would only start itself again.)
    let this = std::env::current_exe().ok().and_then(|exe| exe.canonicalize().ok());
    let beside = this.as_ref().and_then(|exe| exe.parent().map(|dir| dir.join("narsil-desktop"))).filter(|desktop| desktop.canonicalize().ok() != this);
    let places: [Option<std::path::PathBuf>; 5] = [
        beside,
        Some("/Applications/narsil.app/Contents/MacOS/narsil".into()),
        Some(format!("{home}/Applications/narsil.app/Contents/MacOS/narsil").into()),
        Some("/usr/bin/narsil-desktop".into()),
        Some(format!("{home}/.local/bin/narsil-desktop").into()),
    ];
    let Some(desktop) = places.into_iter().flatten().find(|p| p.is_file()) else {
        bail!(
            "this build of narsil has no window in it. Install the desktop application, or build it from the source: \
             cargo install --path . --features desktop"
        );
    };
    let mut run = std::process::Command::new(desktop);
    run.arg("ui");
    if window.install {
        run.arg("--install");
    }
    if window.uninstall {
        run.arg("--uninstall");
    }
    if let Some(id) = window.session {
        run.args(["--session", &id]);
    }
    if window.cont {
        run.arg("--continue");
    }
    Err(anyhow!("could not start the desktop application: {}", run.exec()))
}

fn cwd() -> Result<String> {
    Ok(std::env::current_dir().context("reading the current directory")?.to_string_lossy().into_owned())
}

fn require_configured(paths: &Paths) -> Result<Config> {
    let cfg = Config::load(paths)?;
    if !cfg.is_configured() {
        bail!("narsil is not configured yet; run `narsil setup`");
    }
    Ok(cfg)
}

async fn dispatch(cli: Cli) -> Result<()> {
    let paths = Paths::resolve();
    // The daemon sets up its own logging once its database is open, since it also records spans.
    let role = match &cli.cmd {
        Some(Cmd::Daemon) => None,
        None | Some(Cmd::Chat { .. }) | Some(Cmd::Resume { .. }) => Some(telemetry::Role::Tui),
        _ => Some(telemetry::Role::Cli),
    };
    let _telemetry = role.map(|role| {
        let _ = std::fs::create_dir_all(&paths.state_dir);
        telemetry::init(role, &paths, &Config::load(&paths).unwrap_or_default())
    });
    match cli.cmd {
        None => open_tui(&paths, cli.session, cli.cont, false, cli.ssh).await,
        // Taken in `main`, before there is a runtime to be in.
        Some(Cmd::Ui { .. }) => Ok(()),
        Some(Cmd::Chat { cont, session }) => open_tui(&paths, session.or(cli.session), cont || cli.cont, false, cli.ssh).await,
        Some(Cmd::Resume { id }) => {
            let pick = id.is_none();
            open_tui(&paths, id, false, pick, None).await
        }
        Some(Cmd::Setup(a)) => {
            setup::run(
                &paths,
                setup::SetupOpts {
                    provider: a.provider,
                    name: a.name,
                    base_url: a.base_url,
                    api_key_env: a.api_key_env,
                    model: a.model,
                    yes: a.yes,
                    no_test: a.no_test,
                    obsidian: a.obsidian,
                    no_restart: a.no_restart,
                },
            )
            .await
        }
        Some(Cmd::Start) => service::start(&paths, false).await,
        Some(Cmd::Stop) => service::stop(&paths).await,
        Some(Cmd::Restart) => {
            service::stop(&paths).await?;
            service::start(&paths, false).await
        }
        Some(Cmd::Status) => service::status(&paths).await,
        Some(Cmd::Update { check, no_restart }) => update::update(&paths, update::Opts { check, no_restart }).await,
        Some(Cmd::Daemon) => daemon::run(paths).await,
        Some(Cmd::Run(a)) => cmd_run(&paths, a).await,
        Some(Cmd::Sessions { cmd }) => cmd_sessions(&paths, cmd.unwrap_or(SessionsCmd::List { all: false, limit: 30 })).await,
        Some(Cmd::Goal { cmd }) => cmd_goal(&paths, cmd).await,
        Some(Cmd::Memory { cmd }) => cmd_memory(&paths, cmd),
        Some(Cmd::Mcp { cmd }) => cmd_mcp(&paths, cmd.unwrap_or(McpCmd::List)).await,
        Some(Cmd::Ssh { cmd }) => cmd_ssh(&paths, cmd.unwrap_or(SshCmd::List)).await,
        Some(Cmd::Phone { cmd }) => cmd_phone(&paths, cmd.unwrap_or(PhoneCmd::Status)).await,
        Some(Cmd::Pack { cmd }) => match cmd.unwrap_or(PackCmd::List) {
            PackCmd::List => pack::list(&paths),
            PackCmd::Add { source, rev, yes } => pack::add(&paths, &source, rev.as_deref(), &pack::Terminal { yes }).await,
            PackCmd::Update { name, rev, yes } => pack::update(&paths, name.as_deref(), rev.as_deref(), &pack::Terminal { yes }).await,
            PackCmd::Remove { name } => pack::remove(&paths, &name, &pack::Terminal { yes: false }).await,
            PackCmd::Enable { name } => pack::enable(&paths, &name, true, &pack::Terminal { yes: false }).await,
            PackCmd::Disable { name } => pack::enable(&paths, &name, false, &pack::Terminal { yes: false }).await,
        },
        Some(Cmd::Config { cmd }) => cmd_config(&paths, cmd.unwrap_or(ConfigCmd::Path)),
        Some(Cmd::Doctor) => cmd_doctor(&paths).await,
        Some(Cmd::Trace { id, timeline, flamegraph, chrome, folded, json }) => {
            cmd_trace(&paths, id, TraceOut { timeline, flamegraph, chrome, folded, json })
        }
        Some(Cmd::Stats { since }) => cmd_stats(&paths, &since),
        Some(Cmd::Usage { id, json }) => cmd_usage(&paths, id, json),
        Some(Cmd::Work { clear: true, .. }) => {
            let conn = client::Conn::connect_or_start(&paths).await?;
            let said = conn.call(proto::Command::WorkClear { cwd: cwd()? }).await?;
            let dropped: Vec<String> = serde_json::from_value(said["dropped"].clone()).unwrap_or_default();
            match dropped.len() {
                0 => println!("nothing unfinished here"),
                n => println!("dropped {n} unfinished item{}: {}", if n == 1 { "" } else { "s" }, dropped.join(", ")),
            }
            Ok(())
        }
        Some(Cmd::Work { item, .. }) => cmd_work(&paths, &item.join(" ")),
        Some(Cmd::Logs { follow, lines, session }) => cmd_logs(&paths, follow, lines, session),
        Some(Cmd::Service { cmd }) => match cmd {
            ServiceCmd::Install => service::install(&paths),
            ServiceCmd::Uninstall => service::uninstall(),
        },
    }
}

async fn open_tui(paths: &Paths, session: Option<String>, cont: bool, pick: bool, ssh: Option<String>) -> Result<()> {
    let cfg = require_configured(paths)?;
    if !std::io::stdout().is_terminal() {
        bail!("the TUI needs a terminal; use `narsil run \"...\"` for scripted use");
    }
    // The host is reached before the terminal is taken over, so that one that is away is an ordinary error.
    let cwd = match &ssh {
        Some(host) => ssh_place(&Conn::connect_or_start(paths).await?, host).await?,
        None => cwd()?,
    };
    tui::run(paths.clone(), cfg, tui::Opts { session, cont, pick, cwd }).await
}

/// The place `--ssh host[:dir]` names, looked at through the daemon: `host:/dir`, as the host itself names the directory.
async fn ssh_place(conn: &Conn, given: &str) -> Result<String> {
    let (host, dir) = given.split_once(':').unwrap_or((given, ""));
    let found = conn
        .call(Command::SshOpen { host: host.to_string(), dir: dir.to_string(), auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default() })
        .await?;
    found["place"].as_str().map(str::to_string).ok_or_else(|| anyhow!("the daemon did not say where on {host} that is"))
}

async fn cmd_phone(paths: &Paths, cmd: PhoneCmd) -> Result<()> {
    let conn = Conn::connect_or_start(paths).await?;
    let by_hand = |port: u16, on: bool| format!("tailscale {}", phone::serve_args(port, on).join(" "));
    match cmd {
        PhoneCmd::Status => {
            let now = conn.call(Command::PhoneStatus).await?;
            let trouble = now["trouble"].as_str().unwrap_or_default();
            match (now["on"].as_bool(), trouble) {
                (Some(true), "") => println!("on, at 127.0.0.1:{}", now["port"]),
                (Some(true), why) => println!("on, but {why}"),
                _ => println!("off; `narsil phone on` lets paired phones connect"),
            }
            let phones = now["phones"].as_array().cloned().unwrap_or_default();
            if phones.is_empty() {
                println!("no phones are paired; `narsil phone pair` pairs one");
            }
            for p in &phones {
                let seen = if p["connected"] == true { "connected".to_string() } else { format!("seen {} ago", util::fmt_age(p["last_seen"].as_i64().unwrap_or(0))) };
                println!("  {}  {}  {seen}", p["id"].as_str().unwrap_or_default(), p["name"].as_str().unwrap_or_default());
            }
        }
        PhoneCmd::On { no_serve } => {
            let now = conn.call(Command::PhoneTurn { on: true }).await?;
            if let Some(why) = now["trouble"].as_str().filter(|t| !t.is_empty()) {
                bail!("{why}. Another port can be given in config.toml, under [phone]");
            }
            let port = now["port"].as_u64().unwrap_or_default() as u16;
            println!("narsil is listening at 127.0.0.1:{port}, for paired phones only");
            if no_serve {
                println!("to put it on your tailnet: {}", by_hand(port, true));
                return Ok(());
            }
            println!("putting it on your tailnet: {}", by_hand(port, true));
            match phone::on_tailnet(port, true).await {
                Ok(true) => println!("this account can tell tailscale itself from now on, so it will not ask again"),
                Ok(false) => {}
                // What is left to do is in what it said, when it is to make this account the operator.
                Err(e) if e.downcast_ref::<phone::NotOperator>().is_some() => bail!("{e:#}\nnarsil is ready, and tailscale is not."),
                Err(e) => bail!("{e:#}\nnarsil is ready, and tailscale is not. Once it is, run: {}", by_hand(port, true)),
            }
            println!("done; `narsil phone pair` pairs a phone");
        }
        PhoneCmd::Off => {
            let now = conn.call(Command::PhoneTurn { on: false }).await?;
            let port = now["port"].as_u64().unwrap_or_default() as u16;
            println!("off: no phone can connect");
            if let Err(e) = phone::on_tailnet(port, false).await {
                println!("tailscale did not take it off the tailnet: {e:#}");
                println!("if it was serving it, this takes that away: {}", by_hand(port, false));
            }
        }
        PhoneCmd::Pair { host } => {
            // Before a code is made: one that cannot be shown would only replace one that was.
            let host = match host {
                Some(h) => h,
                None => phone::tailnet_name().await.context("finding this machine's name on the tailnet (`--host` gives another)")?,
            };
            let got = conn.call(Command::PhonePair).await?;
            let (code, port) = (got["code"].as_str().unwrap_or_default(), got["port"].as_u64().unwrap_or_default() as u16);
            let link = phone::link(&host, port, code);
            println!("{}", phone::qr(&link)?);
            println!("Scan this in the narsil app. It works once, for five minutes, and lets that phone");
            println!("have the agent do anything it can do here. Or paste:\n\n  {link}\n");
        }
        PhoneCmd::Forget { phone } => {
            let gone = conn.call(Command::PhoneForget { phone }).await?;
            println!("forgot {}", gone["name"].as_str().unwrap_or_default());
        }
    }
    Ok(())
}

async fn cmd_ssh(paths: &Paths, cmd: SshCmd) -> Result<()> {
    let mut cfg = Config::load(paths)?;
    match cmd {
        SshCmd::List => {
            let hosts = remote::hosts(&cfg);
            if hosts.is_empty() {
                println!("no hosts yet; keep one with `narsil ssh add <name> [user@]address[:port]`, then `narsil --ssh <name>` or /ssh in the TUI");
                return Ok(());
            }
            let width = hosts.iter().map(|h| h.name.len()).max().unwrap_or(0);
            for h in &hosts {
                let dir = if h.dir.is_empty() { String::new() } else { format!("  {}", h.dir) };
                println!("{:<width$}  {}{dir}", h.name, h.target);
            }
        }
        SshCmd::Add { name, address, dir, identity, options } => {
            let mut typed = name.clone();
            if let Some(address) = &address {
                typed.push_str(&format!(" {address}"));
            }
            let (name, mut host) = remote::parse_host(&typed)?;
            host.dir = dir.unwrap_or_default();
            host.identity = identity.unwrap_or_default();
            host.options = options;
            remote::validate(&name, &host)?;
            let changed = cfg.ssh.hosts.insert(name.clone(), host).is_some();
            cfg.save(paths)?;
            println!("{} the host `{name}`; `narsil ssh test {name}` reaches it, `narsil --ssh {name}` works on it", if changed { "changed" } else { "added" });
            reload_daemon(paths).await;
        }
        SshCmd::Rm { name } => {
            if cfg.ssh.hosts.remove(&name).is_none() {
                bail!("no host `{name}` is kept in config.toml (see `narsil ssh list`)");
            }
            cfg.save(paths)?;
            println!("removed the host `{name}`");
            reload_daemon(paths).await;
        }
        SshCmd::Test { host } => {
            let conn = Conn::connect_or_start(paths).await?;
            let (name, dir) = host.split_once(':').unwrap_or((host.as_str(), ""));
            let found = conn
                .call(Command::SshOpen { host: name.to_string(), dir: dir.to_string(), auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default() })
                .await?;
            println!("{} reached: {}", found["place"].as_str().unwrap_or(name), found["says"].as_str().unwrap_or_default());
        }
    }
    Ok(())
}

fn open_store(paths: &Paths) -> Result<Store> {
    paths.ensure()?;
    Store::open(&paths.db_file())
}

// ---- run ------------------------------------------------------------------

async fn cmd_run(paths: &Paths, a: RunArgs) -> Result<()> {
    require_configured(paths)?;
    let mut prompt = a.prompt.join(" ");
    let resume = a.resume && prompt.trim().is_empty();
    if resume && a.session.is_none() {
        bail!("--continue needs --session <id>");
    }
    if prompt.trim().is_empty() && !resume {
        if std::io::stdin().is_terminal() {
            bail!("give a prompt: narsil run \"how many files are in this directory?\"");
        }
        std::io::stdin().read_to_string(&mut prompt)?;
    }
    if prompt.trim().is_empty() && !resume {
        bail!("empty prompt");
    }
    let mut conn = Conn::connect_or_start(paths).await?;
    let mut events = conn.take_events();
    let dir = match (a.cwd, &a.ssh) {
        (_, Some(host)) => ssh_place(&conn, host).await?,
        (Some(d), None) => std::fs::canonicalize(&d).with_context(|| d.clone())?.to_string_lossy().into_owned(),
        (None, None) => cwd()?,
    };
    let sid = match &a.session {
        Some(s) => {
            let v = conn.call(Command::SessionGet { id: s.clone() }).await?;
            let id = v["session"]["id"].as_str().unwrap_or_default().to_string();
            // `--model` on an existing session hands it to that model from here on.
            if let Some(model) = &a.model {
                conn.call(Command::SetModel { session: id.clone(), model: model.clone() }).await?;
            }
            id
        }
        None => {
            let v = conn.call(Command::SessionCreate { cwd: dir, title: None, model: a.model.clone() }).await?;
            v["session"]["id"].as_str().unwrap_or_default().to_string()
        }
    };
    if sid.is_empty() {
        bail!("the daemon returned no session");
    }
    if a.auto {
        conn.call(Command::SetMode { session: sid.clone(), mode: "auto".into() }).await?;
    }
    conn.call(Command::Attach { id: sid.clone() }).await?;
    if resume {
        conn.call(Command::Resume { session: sid.clone() }).await?;
    } else {
        let images = attach::marked(&prompt);
        conn.call(Command::Send { session: sid.clone(), text: prompt, images, pictures: Vec::new() }).await?;
    }

    let mut started = false;
    let mut mid_line = false;
    let mut streamed = false;
    let mut failed = false;
    let mut out = std::io::stdout();
    // On a terminal the steps and the answer are laid out to be read; into a pipe they stay
    // as plain as scripts expect (see runview.rs).
    let colour = std::env::var_os("NO_COLOR").is_none();
    let width = crossterm::terminal::size().map(|(w, _)| w as usize).unwrap_or(80).clamp(40, 100);
    let pretty = std::io::stderr().is_terminal();
    let mut flow = out.is_terminal().then(|| runview::Flow::new(width, colour));
    // What was written last: 0 nothing, 1 a step, 2 some of the answer. A blank line goes between the two kinds.
    let mut last = 0u8;
    macro_rules! before_step {
        () => {
            if let Some(flow) = &mut flow {
                write!(out, "{}", flow.finish())?;
                if !flow.at_line_start() || mid_line {
                    writeln!(out)?;
                }
                out.flush()?;
                *flow = runview::Flow::new(width, colour);
                mid_line = false;
            }
            if pretty && last != 1 {
                eprintln!();
            }
            last = 1;
        };
    }
    loop {
        let Some(env) = events.recv().await else { bail!("lost the connection to the daemon") };
        if env.root.is_empty() {
            continue;
        }
        let sub = env.session != sid;
        let who = env.agent.as_deref().map(|a| format!("[{a}] ")).unwrap_or_default();
        match env.event {
            Event::TextDelta { text } if !sub => {
                if pretty && last == 1 {
                    eprintln!();
                }
                last = 2;
                match &mut flow {
                    Some(flow) => {
                        write!(out, "{}", flow.push(&text))?;
                        mid_line = !flow.at_line_start();
                    }
                    None => {
                        write!(out, "{text}")?;
                        mid_line = !text.ends_with('\n');
                    }
                }
                out.flush()?;
                streamed = true;
            }
            Event::StreamReset if !sub => {
                if let Some(flow) = &mut flow {
                    write!(out, "{}", flow.finish())?;
                    *flow = runview::Flow::new(width, colour);
                }
                if mid_line {
                    writeln!(out)?;
                    mid_line = false;
                }
                streamed = false;
            }
            Event::Message { msg } if !sub && msg.role == Role::Assistant => {
                let text = if streamed { String::new() } else { types::blocks_text(&msg.blocks) };
                if !text.is_empty() {
                    if pretty && last == 1 {
                        eprintln!();
                    }
                    last = 2;
                }
                match &mut flow {
                    // The end of what was said: whatever the flow was holding back, and the line it was on.
                    Some(flow) => {
                        write!(out, "{}{}", flow.push(&text), flow.finish())?;
                        if !flow.at_line_start() {
                            writeln!(out)?;
                        }
                        *flow = runview::Flow::new(width, colour);
                    }
                    None if !text.is_empty() => writeln!(out, "{text}")?,
                    None if mid_line => writeln!(out)?,
                    None => {}
                }
                out.flush()?;
                mid_line = false;
                streamed = false;
            }
            Event::ToolStart { name, input, .. } => {
                // What is shown can be seen over a shoulder: credentials are masked here as in the TUI.
                let summary = secrets::kept(&tools::summarize_call(&name, &input));
                if pretty {
                    before_step!();
                    eprintln!("{}", runview::step(&who, &name, &summary, width, colour));
                } else {
                    eprintln!("{who}> {name} {summary}");
                }
            }
            Event::ToolEnd { is_error, output, .. } => {
                let output = secrets::kept(&output);
                if pretty {
                    eprintln!("{}", runview::outcome(&who, &output, is_error, width, colour));
                    last = 1;
                } else {
                    let lines = output.lines().count();
                    let more = if lines > 1 { format!(" (+{} lines)", lines - 1) } else { String::new() };
                    eprintln!("{who}  {} {}{more}", if is_error { "!" } else { "=" }, first_line(&output, 160));
                }
            }
            Event::Approval { id, tool, summary, asked_by } => {
                let decision = if std::io::stdin().is_terminal() {
                    if pretty {
                        before_step!();
                        let asked = runview::approval(&who, &tool, &secrets::kept(&summary), width, colour);
                        let (prompt, body) = asked.split_last().expect("an approval always has its prompt");
                        body.iter().for_each(|line| eprintln!("{line}"));
                        // The step that follows belongs with the question: no blank line between them.
                        eprint!("{prompt}");
                    } else {
                        eprintln!("\n{who}wants to run {tool}:\n{summary}");
                        eprint!("allow? [y]es / [a]lways / [N]o: ");
                    }
                    let answer = tokio::task::spawn_blocking(|| {
                        let mut line = String::new();
                        let _ = std::io::stdin().read_line(&mut line);
                        line.trim().to_lowercase()
                    })
                    .await?;
                    match answer.as_str() {
                        "y" | "yes" => "allow",
                        "a" | "always" => "always",
                        _ => "deny",
                    }
                } else {
                    match asked_by {
                        // --auto only waives narsil's own checks; a server's question is the user's to answer.
                        Some(server) => eprintln!(
                            "{who}{server} asks for your approval of {tool} and there is no terminal to ask on; refused (--auto does not answer a server's own questions)"
                        ),
                        None => eprintln!("{who}{tool} needs approval and there is no terminal to ask on; denied (use --auto)"),
                    }
                    "deny"
                };
                let _ = conn.call(Command::Approve { id, decision: decision.into() }).await;
            }
            Event::Notice { level, text } => {
                if level == "error" {
                    failed = true;
                }
                if pretty {
                    before_step!();
                    let tint = if !colour { "" } else if level == "error" { runview::RED } else { runview::DIM };
                    eprintln!("  {tint}{who}{} {text}{}", if level == "error" { "✗" } else { "·" }, if colour { runview::RESET } else { "" });
                } else {
                    eprintln!("{who}[{level}] {text}");
                }
            }
            Event::Agent { info } => match info.state.as_str() {
                "queued" => {}
                "running" => {
                    let what = if info.objective.is_empty() { first_line(&info.task, 100) } else { info.objective.clone() };
                    eprintln!("{who}started: {what}");
                }
                state => eprintln!(
                    "{who}{state} after {} ({} tool call{}): {}",
                    util::fmt_duration(info.elapsed(util::now())),
                    info.calls,
                    if info.calls == 1 { "" } else { "s" },
                    first_line(&info.summary, 160)
                ),
            },
            Event::RunState { state } if !sub => {
                if state == "running" {
                    started = true;
                } else if started {
                    break;
                }
            }
            _ => {}
        }
    }
    if let Some(flow) = &mut flow {
        write!(out, "{}", flow.finish())?;
        if !flow.at_line_start() {
            writeln!(out)?;
        }
        out.flush()?;
    }
    // What this request used, as the backend counted it: the same line the TUI puts under a request.
    let used = open_store(paths).ok().and_then(|store| {
        let root = store.get_session(&sid).ok().flatten()?.root_id;
        usage::receipts(&store, &root).pop().map(|(_, tokens)| usage::receipt_line(&tokens))
    });
    if pretty {
        eprintln!();
        if let Some(used) = &used {
            eprintln!("{}", runview::receipt(used, colour));
        }
        eprintln!("{}", runview::footer(&sid, colour));
    } else {
        if let Some(used) = &used {
            eprintln!("({used})");
        }
        // Scripts read this line for the session's id.
        eprintln!("(session {sid})");
    }
    if failed {
        bail!("the run ended with an error");
    }
    Ok(())
}

// ---- sessions -------------------------------------------------------------

fn session_line(s: &Session) -> String {
    let who = match (&s.kind[..], &s.agent_name) {
        ("subagent", Some(n)) => format!("sub:{n}"),
        (k, _) => k.to_string(),
    };
    format!(
        "{}  {:<11} {:<12} {:>4}  {:>6}  {}",
        s.id,
        s.run_state,
        first_line(&who, 12),
        fmt_age(s.updated_at),
        fmt_tokens(s.context_tokens),
        first_line(if s.title.is_empty() { "(untitled)" } else { &s.title }, 60)
    )
}

async fn cmd_sessions(paths: &Paths, cmd: SessionsCmd) -> Result<()> {
    let store = open_store(paths)?;
    match cmd {
        SessionsCmd::List { all, limit } => {
            let sessions = store.list_sessions(all, limit)?;
            if sessions.is_empty() {
                println!("no sessions yet");
                return Ok(());
            }
            println!("{:<8}  {:<11} {:<12} {:>4}  {:>6}  {}", "id", "state", "kind", "age", "ctx", "title");
            for s in sessions {
                println!("{}", session_line(&s));
            }
            println!("\nresume with: narsil resume <id>");
        }
        SessionsCmd::Find { words, limit } => {
            let words: Vec<String> = words.iter().flat_map(|w| w.split_whitespace()).map(str::to_lowercase).collect();
            let found = store.sessions_saying(&words, limit)?;
            if found.is_empty() {
                println!("no session says that");
                return Ok(());
            }
            println!("id        state       kind          age     ctx  title");
            for (s, _, said) in &found {
                println!("{}", session_line(s));
                println!("          {}", crate::secrets::kept(&crate::util::round_the_word(said, &words[0], 100)));
            }
            println!("\nresume with: narsil resume <id>");
        }
        SessionsCmd::Show { id } => {
            let id = store.resolve_session(&id)?;
            let s = store.require_session(&id)?;
            println!("session {}  [{}]  {}  {}", s.id, s.run_state, s.model, s.cwd);
            for m in store.messages_from(&id, 0)? {
                for b in &m.blocks {
                    match (m.role, m.kind, b) {
                        (Role::User, MsgKind::Message, Block::Text { text }) => println!("\n> {text}"),
                        (Role::User, MsgKind::Compaction, Block::Text { .. }) => println!("\n--- context compacted ---"),
                        (Role::User, MsgKind::Note, Block::Text { text }) => println!("\n({})", first_line(text, 120)),
                        (Role::Assistant, _, Block::Text { text }) => println!("\n{text}"),
                        (_, _, Block::ToolUse { name, input, .. }) => {
                            println!("  * {name} {}", tools::summarize_call(name, input))
                        }
                        (_, _, Block::ToolResult { content, is_error, .. }) => {
                            println!("    {} {}", if *is_error { "!" } else { "=" }, first_line(content, 140))
                        }
                        _ => {}
                    }
                }
            }
        }
        SessionsCmd::Model { id, model } => {
            // A goal's id stands for the session that works on it.
            let id = match store.resolve_goal(&id) {
                Ok(goal) => store.goal_get(&goal)?.and_then(|g| g.session_id).ok_or_else(|| anyhow!("goal {goal} has not started a session yet"))?,
                Err(_) => store.resolve_session(&id)?,
            };
            let conn = client::Conn::connect_or_start(paths).await?;
            let said = conn.call(proto::Command::SetModel { session: id.clone(), model: model.clone() }).await?;
            match said["deferred"] == true {
                true => println!("session {id} is at work: {model} takes over at its next step"),
                false => println!("session {id} now uses {model}"),
            }
        }
        SessionsCmd::Rm { id } => {
            let id = store.resolve_session(&id)?;
            if let Some(st) = service::ping(paths).await {
                let running = st["running"].as_array().cloned().unwrap_or_default();
                if running.iter().any(|r| r.as_str() == Some(id.as_str())) {
                    bail!("session {id} is running; interrupt it first");
                }
            }
            store.delete_session(&id)?;
            println!("deleted session {id}");
        }
    }
    Ok(())
}

// ---- goals ----------------------------------------------------------------

async fn cmd_goal(paths: &Paths, cmd: GoalCmd) -> Result<()> {
    match cmd {
        GoalCmd::Add { objective, dir, ssh, model } => {
            require_configured(paths)?;
            let objective = objective.join(" ");
            let conn = Conn::connect_or_start(paths).await?;
            let dir = match (dir, ssh) {
                (_, Some(host)) => ssh_place(&conn, &host).await?,
                (Some(d), None) => std::fs::canonicalize(&d).with_context(|| d.clone())?.to_string_lossy().into_owned(),
                (None, None) => cwd()?,
            };
            let v = conn.call(Command::GoalAdd { objective, cwd: dir, model }).await?;
            let gid = v["goal"]["id"].as_str().unwrap_or("?");
            let sid = v["session"]["id"].as_str().unwrap_or("?");
            println!("goal {gid} started; the agent will work on it until it is done or blocked");
            println!("  watch:   narsil -s {sid}");
            println!("  status:  narsil goal show {gid}");
            println!("  pause:   narsil goal pause {gid}");
        }
        GoalCmd::List { all } => {
            let goals = open_store(paths)?.goal_list(all)?;
            if goals.is_empty() {
                println!("no {}goals", if all { "" } else { "open " });
                return Ok(());
            }
            println!("{:<8}  {:<9} {:>5}  {:>4}  {}", "id", "status", "turns", "age", "objective");
            for g in goals {
                println!(
                    "{}  {:<9} {:>5}  {:>4}  {}",
                    g.id,
                    g.status,
                    g.iterations,
                    fmt_age(g.created_at),
                    first_line(&format!("{}{}", if g.open_ended() { "[open-ended, runs until stopped] " } else { "" }, g.objective), 90)
                );
            }
            if service::ping(paths).await.is_none() {
                println!("\nthe daemon is not running, so no goal is being worked on: narsil start");
            }
        }
        GoalCmd::Show { id } => {
            let store = open_store(paths)?;
            let id = store.resolve_goal(&id)?;
            let g = store.goal_get(&id)?.ok_or_else(|| anyhow!("no such goal"))?;
            println!("goal {}  [{}]  turn {}  started {} ago", g.id, g.status, g.iterations, fmt_age(g.created_at));
            println!("  dir:     {}", g.cwd);
            if let Some(s) = &g.session_id {
                println!("  session: {s}   (narsil -s {s})");
            }
            println!("\n{}\n", g.objective.trim());
            if !g.note.is_empty() {
                println!("{}: {}\n", g.status, g.note.trim());
            }
            for l in store.goal_logs(&id, 200)? {
                let when = chrono::DateTime::from_timestamp(l.ts, 0)
                    .map(|t| t.with_timezone(&chrono::Local).format("%m-%d %H:%M").to_string())
                    .unwrap_or_default();
                println!("{when}  {:<8} {}", l.kind, l.text.trim().replace('\n', "\n                      "));
            }
        }
        GoalCmd::Pause { id } => goal_action(paths, &id, "pause", "paused").await?,
        GoalCmd::Resume { id } => goal_action(paths, &id, "resume", "active").await?,
        GoalCmd::Cancel { id } => goal_action(paths, &id, "cancel", "cancelled").await?,
        GoalCmd::Limit { id, limit } => {
            let conn = client::Conn::connect_or_start(paths).await?;
            let said = conn.call(proto::Command::GoalAction { id: id.clone(), action: format!("limit {limit}") }).await?;
            let goal: store::Goal = serde_json::from_value(said["goal"].clone())?;
            println!("goal {} may work {}", goal.id, goal.allowance(util::now()));
        }
    }
    Ok(())
}

async fn goal_action(paths: &Paths, id: &str, action: &str, status: &str) -> Result<()> {
    if let Ok(conn) = Conn::connect(paths).await {
        conn.call(Command::GoalAction { id: id.to_string(), action: action.to_string() }).await?;
    } else {
        // No daemon: the goals table is the control plane, so edit it directly.
        let store = open_store(paths)?;
        let id = store.resolve_goal(id)?;
        store.goal_set_status(&id, status, &format!("{action} by the user"))?;
        if status == "active" {
            println!("the daemon is not running; start it to resume work: narsil start");
        }
    }
    println!("goal {id}: {status}");
    Ok(())
}

// ---- memory ---------------------------------------------------------------

fn cmd_memory(paths: &Paths, cmd: MemoryCmd) -> Result<()> {
    let store = open_store(paths)?;
    let cfg = Config::load(paths)?;
    let project = context::project_scope(&cwd()?);
    // Say so when the notes cannot be reached, since what follows is then the index's copy.
    let report = |r: &memory::Refresh| {
        if !r.available {
            eprintln!("note: {}", r.why);
        }
        r.problems.iter().for_each(|p| eprintln!("note: {p}"));
    };
    let show = |m: &store::Memory| {
        let scope = if m.scope == "global" { "global".to_string() } else { m.scope.replacen(':', " ", 1) };
        println!("#{}  [{} · {}]  {}", m.id, scope, m.kind, m.title);
        for line in m.body.trim().lines() {
            println!("      {line}");
        }
    };
    match cmd {
        MemoryCmd::List { all } => {
            let scopes = if all { Vec::new() } else { vec!["global".to_string(), project] };
            report(&memory::refresh(&store, &cfg, paths));
            let items = store.memory_list(&scopes, 500)?;
            if items.is_empty() {
                println!("memory is empty");
            }
            items.iter().for_each(show);
        }
        MemoryCmd::Add { text, title, project: in_project, kind } => {
            let body = text.join(" ");
            if body.trim().is_empty() {
                bail!("nothing to remember");
            }
            let title = title.unwrap_or_else(|| first_line(&body, 60));
            let scope = if in_project { project } else { "global".to_string() };
            let entry = memory::Entry { scope: &scope, kind: &kind, title: &title, body: body.trim(), source: None };
            let saved = memory::save(&store, &cfg, paths, &entry)?;
            println!(
                "saved as #{}{}; new sessions will see it",
                saved.id,
                if saved.held { " (held: the memory folder is not reachable right now)" } else { "" }
            );
        }
        MemoryCmd::Search { query } => {
            report(&memory::refresh(&store, &cfg, paths));
            let items = store.memory_search(&query.join(" "), &[], 20)?;
            if items.is_empty() {
                println!("no matches");
            }
            items.iter().for_each(show);
        }
        MemoryCmd::Rm { id } => {
            if memory::delete(&store, &cfg, paths, id)? {
                println!("forgot #{id}");
            } else {
                bail!("there is no memory #{id}");
            }
        }
        MemoryCmd::Sync => {
            let root = memory::root(&cfg, paths);
            println!("memory notes: {}{}", root.dir.display(), if root.vault.is_some() { " (in the Obsidian vault)" } else { "" });
            let r = memory::refresh(&store, &cfg, paths);
            println!("{}", r.summary());
            r.problems.iter().for_each(|p| println!("  ! {p}"));
            println!("{} entries indexed", store.memory_durable()?.len());
        }
        MemoryCmd::Restore => {
            let r = memory::restore(&store, &cfg, paths)?;
            println!("{}", r.summary());
            r.problems.iter().for_each(|p| println!("  ! {p}"));
        }
    }
    Ok(())
}

// ---- mcp ------------------------------------------------------------------

async fn cmd_mcp(paths: &Paths, cmd: McpCmd) -> Result<()> {
    let mut cfg = Config::load(paths)?;
    let known = |cfg: &Config, name: &str| -> Result<()> {
        if cfg.mcp.servers.contains_key(name) {
            Ok(())
        } else {
            bail!("no MCP server `{name}` is configured (see `narsil mcp list`)")
        }
    };
    match cmd {
        McpCmd::List => {
            // Whether a server is connected is known only to the daemon.
            let live = match Conn::connect(paths).await {
                Ok(conn) => conn.call(Command::McpServers).await.ok().and_then(|v| serde_json::from_value::<Vec<mcp::ServerInfo>>(v).ok()),
                Err(_) => None,
            };
            let running = live.is_some();
            let servers = live.unwrap_or_else(|| mcp::servers(paths, &cfg));
            if servers.is_empty() {
                println!("no MCP servers configured; add Notion with `narsil mcp add notion`, or any server with `narsil mcp add <name> <url>`");
                return Ok(());
            }
            let width = servers.iter().map(|s| s.name.len()).max().unwrap_or(0);
            for s in &servers {
                let mut parts = vec![match (&s.state, running) {
                    (mcp::State::Disabled, _) => "disabled".to_string(),
                    (_, false) => "daemon not running".to_string(),
                    (state, true) => state.label(),
                }];
                if s.oauth {
                    parts.push(match &s.signed_in {
                        Some(account) if !account.is_empty() => format!("signed in ({account})"),
                        Some(_) => "signed in".to_string(),
                        None => "not signed in".to_string(),
                    });
                }
                parts.push(format!("{} tool{}", s.tools, if s.tools == 1 { "" } else { "s" }));
                if !s.pack.is_empty() {
                    parts.push(format!("from the {} pack", s.pack));
                }
                println!("{:<width$}  {}", s.name, parts.join(", "));
                println!("{:<width$}  {}", "", s.target);
            }
        }
        McpCmd::Add { name, url, command, env, headers, bearer_env, tools, no_check } => {
            if cfg.mcp.servers.contains_key(&name) {
                bail!("there is already an MCP server `{name}`; remove it first with `narsil mcp rm {name}`");
            }
            let mut server = match (url, command.split_first()) {
                (Some(_), Some(_)) => bail!("give a url or a command after `--`, not both"),
                (Some(url), None) => config::McpServerConfig { url, ..Default::default() },
                (None, Some((program, args))) => config::McpServerConfig { command: program.clone(), args: args.to_vec(), ..Default::default() },
                (None, None) => mcp::preset(&name)
                    .ok_or_else(|| anyhow!("give `{name}` a url, or a command after `--` (only {} are known without one)", mcp::KNOWN))?,
            };
            for pair in env {
                let (k, v) = pair.split_once('=').ok_or_else(|| anyhow!("--env takes KEY=VALUE, not {pair:?}"))?;
                server.env.insert(k.trim().to_string(), v.to_string());
            }
            for pair in headers {
                let (k, v) = pair.split_once(':').ok_or_else(|| anyhow!("--header takes \"Name: value\""))?;
                server.headers.insert(k.trim().to_string(), v.trim().to_string());
            }
            server.bearer_env = bearer_env.unwrap_or_default();
            server.tools = tools;
            if !server.url.is_empty() && !server.env.is_empty() {
                bail!("--env is for local servers; a remote one takes --header or --bearer-env");
            }
            if !server.command.is_empty() && (!server.headers.is_empty() || !server.bearer_env.is_empty()) {
                bail!("--header and --bearer-env are for remote servers; a local one takes --env");
            }
            mcp::validate(&name, &server)?;
            let oauth = mcp::uses_oauth(&server);
            let hint = mcp::sign_in_hint(paths, &name, &server);
            let signed_out = oauth && mcp::oauth::grant(paths, &name).is_none_or(|g| g.access_token.is_empty());
            cfg.mcp.servers.insert(name.clone(), server);
            cfg.save(paths)?;
            println!("added MCP server `{name}` to {}", paths.config_file().display());
            if no_check {
                if signed_out {
                    println!("if it asks for sign-in: {hint}");
                }
            } else {
                // Tried now, so that a wrong address or command is found out here and not later, somewhere else.
                match tokio::time::timeout(std::time::Duration::from_secs(20), mcp::refresh(paths, &cfg, &name)).await {
                    Ok(Ok(n)) => {
                        println!("connected: it offers {n} tool{}", if n == 1 { "" } else { "s" });
                        // Google's servers list their tools to anyone, and want a sign-in only to use one.
                        if signed_out && cfg.mcp.servers.get(&name).is_some_and(mcp::wants_own_client) {
                            println!("to use them, sign in: {hint}");
                        }
                    }
                    Ok(Err(e)) if mcp::asks_for_sign_in(&e) => println!("it answers, and wants signing in to: {hint}\n(if it takes a token instead, add it with --bearer-env VAR or --header \"Authorization: Bearer <token>\")"),
                    failed => {
                        let why = match &failed {
                            Ok(Err(e)) => mcp::explain(e),
                            _ => "it did not answer within 20 seconds".to_string(),
                        };
                        eprintln!("\nbut it could not be reached: {why}");
                        if let Ok(Err(e)) = &failed {
                            eprintln!("  ({})", util::first_line(&format!("{e:#}"), 300));
                        }
                        eprintln!("\nIt is kept as given, and tried again whenever narsil starts. If it is wrong:");
                        eprintln!("  narsil mcp rm {name}        and add it again");
                        eprintln!("  narsil mcp tools {name}     tries it again as it is");
                    }
                }
            }
            reload_daemon(paths).await;
        }
        McpCmd::Rm { name } => {
            known(&cfg, &name)?;
            pack::owned(&cfg.mcp.servers[&name], &name)?;
            cfg.mcp.servers.remove(&name);
            cfg.save(paths)?;
            mcp::oauth::remove(paths, &name)?;
            println!("removed MCP server `{name}`");
            reload_daemon(paths).await;
        }
        McpCmd::Enable { name } | McpCmd::Disable { name } if !cfg.mcp.servers.contains_key(&name) => known(&cfg, &name)?,
        McpCmd::Enable { name } | McpCmd::Disable { name } if !cfg.mcp.servers[&name].pack.is_empty() => pack::owned(&cfg.mcp.servers[&name], &name)?,
        McpCmd::Enable { name } => {
            if let Some(s) = cfg.mcp.servers.get_mut(&name) {
                s.enabled = true;
            }
            cfg.save(paths)?;
            println!("MCP server `{name}` enabled");
            reload_daemon(paths).await;
        }
        McpCmd::Disable { name } => {
            if let Some(s) = cfg.mcp.servers.get_mut(&name) {
                s.enabled = false;
            }
            cfg.save(paths)?;
            println!("MCP server `{name}` disabled; its tools are no longer offered");
            reload_daemon(paths).await;
        }
        McpCmd::Login { name, client_file, client_id, client_secret } => {
            known(&cfg, &name)?;
            let server = &cfg.mcp.servers[&name];
            if server.url.is_empty() {
                bail!("`{name}` is a local server; there is nothing to sign in to");
            }
            if !mcp::uses_oauth(server) {
                bail!("`{name}` is given its token by its configuration (bearer_env or an Authorization header), not by signing in");
            }
            let client = match (client_file, client_id) {
                (Some(file), _) => Some(mcp::oauth::read_client_file(&util::expand_tilde(&file.to_string_lossy()))?),
                (None, Some(id)) => Some((id, client_secret.unwrap_or_default())),
                (None, None) => None,
            };
            if let Some((id, secret)) = client {
                mcp::oauth::set_client(paths, &name, &id, &secret).await?;
                println!("signing in to {name} with your client {id} (kept in {})", mcp::oauth::file(paths).display());
            }
            let grant = mcp::oauth::login(paths, &name, &server.url, &server.scopes, |url| {
                println!("Sign in to {name} in the browser. If it did not open, visit:\n\n  {url}\n\nWaiting (up to 10 minutes)...");
            })
            .await
            .map_err(mcp::explained)
            .map_err(|e| {
                // A server on this machine is the usual case of a sign-in that was never needed.
                if mcp::on_this_machine(&server.url) {
                    anyhow!(
                        "{e:#}\n\n`{name}` is on this machine, and a server here is not signed in to in the browser: it takes a token, or \
                         nothing. So there is no need for `narsil mcp login {name}`. Put its address right if it is wrong (`narsil mcp rm {name}`, \
                         and add it again), give it its token with --bearer-env or --header if it wants one, and `narsil mcp tools {name}` \
                         says whether it is reached."
                    )
                } else {
                    e
                }
            })?;
            println!("signed in to {name}{}", if grant.account.is_empty() { String::new() } else { format!(" ({})", grant.account) });
            if server.enabled {
                match mcp::refresh(paths, &cfg, &name).await {
                    Ok(n) => println!("{n} tool{} available", if n == 1 { "" } else { "s" }),
                    Err(e) => eprintln!("note: signed in, but listing its tools failed: {e:#}"),
                }
            }
            reload_daemon(paths).await;
        }
        McpCmd::Logout { name } => {
            known(&cfg, &name)?;
            if mcp::oauth::forget(paths, &name)? {
                println!("signed out of {name}");
                reload_daemon(paths).await;
            } else {
                println!("not signed in to {name}");
            }
        }
        McpCmd::Tools { name } => {
            known(&cfg, &name)?;
            if !cfg.mcp.servers[&name].enabled {
                bail!("`{name}` is disabled; enable it first with `narsil mcp enable {name}`");
            }
            mcp::refresh(paths, &cfg, &name).await.map_err(mcp::explained)?;
            let tools = mcp::tool_names(&cfg, &name);
            if tools.is_empty() {
                println!("{name} offers no tools");
            }
            let width = tools.iter().map(|(t, ..)| t.len()).max().unwrap_or(0);
            for (tool, offered, read_only) in &tools {
                let mut notes = Vec::new();
                if *read_only {
                    notes.push("read-only");
                }
                if !offered {
                    notes.push("not offered (not in `tools`)");
                }
                println!("{tool:<width$}  {}", notes.join(", "));
            }
            reload_daemon(paths).await;
        }
    }
    Ok(())
}

/// Have a running daemon pick up a change to MCP servers. Without one there
/// is nothing to tell: it reads everything when it starts.
async fn reload_daemon(paths: &Paths) {
    if let Ok(conn) = Conn::connect(paths).await
        && let Err(e) = conn.call(Command::Reload).await
    {
        eprintln!("note: the running daemon did not take the change ({e:#}); run `narsil restart`");
    }
}

// ---- config, doctor, logs -------------------------------------------------

fn cmd_config(paths: &Paths, cmd: ConfigCmd) -> Result<()> {
    match cmd {
        ConfigCmd::Path => {
            let mark = |p: &std::path::Path| if p.exists() { "" } else { "  (not created yet)" };
            for (label, p) in [
                ("config", paths.config_file()),
                ("soul", paths.soul_file()),
                ("agents", paths.agents_file()),
                ("credentials", paths.credentials_file()),
                ("database", paths.db_file()),
                ("log", paths.log_file()),
                ("socket", paths.socket()),
            ] {
                println!("{label:<12} {}{}", p.display(), mark(&p));
            }
        }
        ConfigCmd::Show => {
            let file = paths.config_file();
            print!("{}", std::fs::read_to_string(&file).with_context(|| format!("{} (run `narsil setup`)", file.display()))?);
        }
        ConfigCmd::Edit { which } => {
            let file = match which.as_deref().unwrap_or("config") {
                "config" => paths.config_file(),
                "soul" => paths.soul_file(),
                "agents" => paths.agents_file(),
                other => bail!("unknown file {other:?}; choose config, soul or agents"),
            };
            if !file.exists() {
                config::write_default_guidance(paths)?;
                if !file.exists() {
                    bail!("{} does not exist yet; run `narsil setup`", file.display());
                }
            }
            let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR")).unwrap_or_else(|_| "vi".into());
            let status = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("{editor} {}", util::shell_quote(&file.to_string_lossy())))
                .status()?;
            if !status.success() {
                bail!("{editor} exited with an error");
            }
            println!("SOUL.md and AGENTS.md apply to new sessions (and after the next compaction);");
            println!("config.toml applies after `narsil restart` or /reload.");
        }
    }
    Ok(())
}

async fn cmd_doctor(paths: &Paths) -> Result<()> {
    // Each check is printed as it is known: the model backends, asked over the network, come last.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let looking = tokio::spawn(doctor::run(paths.clone(), tx));
    let mut checks = Vec::new();
    while let Some(check) = rx.recv().await {
        let mark = match check.level {
            doctor::Level::Good => "✓",
            doctor::Level::Note => "·",
            doctor::Level::Warn => "!",
            doctor::Level::Bad => "✗",
        };
        println!("{mark} {:<11} {}", check.name, check.text);
        for line in &check.more {
            println!("              {line}");
        }
        std::io::stdout().flush()?;
        checks.push(check);
    }
    looking.await?;
    println!("\n{}", doctor::verdict(&checks));
    Ok(())
}

fn cmd_work(paths: &Paths, item: &str) -> Result<()> {
    let store = open_store(paths)?;
    let cfg = Config::load(paths)?;
    let project = context::project_dir(&cwd()?);
    let state = work::refresh(&store, &cfg, paths);
    if !state.available {
        eprintln!("note: {}", state.why);
    }
    state.problems.iter().for_each(|p| eprintln!("note: {p}"));
    let view = work::Overview::of(&store, &project)?;
    if !item.trim().is_empty() {
        let found = view.find(item).ok_or_else(|| anyhow!("there is no work item called {item:?} in {project}"))?;
        println!("[{}] {}", found.status.replace('_', " "), view.bundle(found));
        if !found.result.trim().is_empty() {
            println!("Result:\n{}", found.result.trim());
        }
        if let Some(path) = &found.path {
            println!("\nnote: {}", work::root(&cfg, paths).dir.join(path).display());
        }
        return Ok(());
    }
    if view.items.is_empty() {
        println!("no work is laid out for {project}");
        return Ok(());
    }
    fn show(view: &work::Overview, item: &work::Item, depth: usize) {
        let blockers = view.open_blockers(item);
        let mark = match item.status.as_str() {
            "done" => "✓",
            "dropped" => "✗",
            "waiting" => "?",
            "in_progress" => "▶",
            _ if !view.children(&item.id).is_empty() => "▾",
            _ if !blockers.is_empty() => "·",
            _ => "○",
        };
        let mut extra = String::new();
        if item.status == "in_progress" && !item.claimed_by.is_empty() {
            extra = if item.claimed_agent.is_empty() { format!("  (session {})", item.claimed_by) } else { format!("  (subagent {})", item.claimed_agent) };
        } else if !blockers.is_empty() && !item.closed() {
            extra = format!("  (after {})", blockers.iter().map(|b| b.title.as_str()).collect::<Vec<_>>().join(", "));
        }
        println!("{}{mark} {}{extra}", "  ".repeat(depth), item.title);
        for part in view.children(&item.id) {
            show(view, part, depth + 1);
        }
    }
    for top in view.items.iter().filter(|i| i.parent.is_none()) {
        show(&view, top, 0);
    }
    let brief = view.brief();
    if !brief.is_empty() {
        println!("\n{brief}");
    }
    println!("notes: {}", work::root(&cfg, paths).dir.display());
    Ok(())
}

struct TraceOut {
    timeline: bool,
    flamegraph: Option<String>,
    chrome: Option<String>,
    folded: bool,
    json: bool,
}

/// The session tree a trace is about: a goal's, a session's, or the latest one.
fn trace_root(store: &Store, id: Option<&str>) -> Result<String> {
    match id {
        None => store.latest_span_root()?.ok_or_else(|| anyhow!("nothing has been recorded yet; the daemon records what it does as it runs")),
        Some(id) => {
            if let Ok(goal) = store.resolve_goal(id) {
                let session = store.goal_get(&goal)?.and_then(|g| g.session_id).ok_or_else(|| anyhow!("goal {goal} has not started a session yet"))?;
                return Ok(store.require_session(&session)?.root_id);
            }
            Ok(store.require_session(&store.resolve_session(id)?)?.root_id)
        }
    }
}

fn cmd_usage(paths: &Paths, id: Option<String>, as_json: bool) -> Result<()> {
    let store = open_store(paths)?;
    let root = match &id {
        Some(_) => trace_root(&store, id.as_deref())?,
        None => store.latest_usage_root()?.ok_or_else(|| anyhow!("no request to a model has been recorded yet"))?,
    };
    let session = store.require_session(&root)?;
    let report = usage::report(&store, &Config::load(paths)?, &session)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&usage::json(&report))?);
        return Ok(());
    }
    let width = crossterm::terminal::size().map(|(w, _)| w as usize).unwrap_or(90).clamp(60, 100);
    println!("session {root}  {}", first_line(&session.title, 60));
    println!();
    usage::lines(&report, width).iter().for_each(|l| println!("{l}"));
    Ok(())
}

fn cmd_trace(paths: &Paths, id: Option<String>, out: TraceOut) -> Result<()> {
    let store = open_store(paths)?;
    let root = trace_root(&store, id.as_deref())?;
    let spans = store.spans_for_root(&root)?;
    if spans.is_empty() {
        bail!("nothing is recorded for session {root} (it ran before recording existed, or its records were pruned)");
    }
    let now = telemetry::now_ms();
    if out.json {
        println!("{}", serde_json::to_string_pretty(&spans)?);
        return Ok(());
    }
    if out.folded {
        telemetry::folded(&spans, now).iter().for_each(|l| println!("{l}"));
        return Ok(());
    }
    let mut wrote = false;
    if let Some(file) = &out.flamegraph {
        let title = store.get_session(&root)?.map(|s| first_line(&s.title, 80)).filter(|t| !t.is_empty()).unwrap_or_else(|| root.clone());
        std::fs::write(file, telemetry::flamegraph(&spans, now, &format!("narsil: {title}"))?).with_context(|| format!("writing {file}"))?;
        println!("flamegraph written to {file} (open it in a browser)");
        wrote = true;
    }
    if let Some(file) = &out.chrome {
        std::fs::write(file, telemetry::chrome_trace(&spans, now).to_string()).with_context(|| format!("writing {file}"))?;
        println!("trace written to {file} (open it at ui.perfetto.dev or chrome://tracing)");
        wrote = true;
    }
    if wrote {
        return Ok(());
    }
    let width = if std::io::stdout().is_terminal() { crossterm::terminal::size().map(|(w, _)| w as usize).unwrap_or(120) } else { 140 };
    let lines = if out.timeline { telemetry::timeline(&spans, now) } else { telemetry::tree(&spans, &telemetry::Notes::load(&store, &spans), now, width.clamp(60, 200)) };
    lines.iter().for_each(|l| println!("{l}"));
    println!();
    telemetry::summary(&spans, now).iter().for_each(|l| println!("{l}"));
    Ok(())
}

fn cmd_stats(paths: &Paths, since: &str) -> Result<()> {
    let (digits, unit) = since.trim().split_at(since.trim().find(|c: char| !c.is_ascii_digit()).unwrap_or(since.trim().len()));
    let n: i64 = digits.parse().map_err(|_| anyhow!("--since takes a number and a unit, such as 30m, 24h or 7d"))?;
    let ms = n * match unit {
        "m" | "min" => 60_000,
        "h" | "" => 3_600_000,
        "d" => 86_400_000,
        other => bail!("unknown unit {other:?}; use m, h or d"),
    };
    let store = open_store(paths)?;
    let now = telemetry::now_ms();
    let spans = store.spans_since(now - ms)?;
    println!("the last {since}:");
    telemetry::stats(&spans, now).iter().for_each(|l| println!("{l}"));
    Ok(())
}

/// A log line as written to a terminal: each part in its own colour, as in the TUI's /logs.
/// `level` is the level of the line before, for a line that continues it; the level of this one is returned.
fn coloured_log_line(line: &str, level: u8) -> (String, u8) {
    use telemetry::LogPart::*;
    let (parts, level) = telemetry::log_parts(line, level);
    let mut out = String::new();
    for (part, piece) in parts {
        let tint = match part {
            Time | Mark | Key | Text(0) => "\x1b[90m",
            Level(3) => "\x1b[1;31m",
            Level(2) => "\x1b[1;33m",
            Level(1) => "\x1b[32m",
            Level(_) | Value => "\x1b[36m",
            Session => "\x1b[94m",
            Agent | Text(2) => "\x1b[33m",
            Goal => "\x1b[35m",
            Text(3) => "\x1b[31m",
            Text(_) => "",
        };
        if tint.is_empty() { out.push_str(&piece) } else { out.push_str(&format!("{tint}{piece}\x1b[0m")) }
    }
    (out, level)
}

fn cmd_logs(paths: &Paths, follow: bool, lines: usize, session: Option<String>) -> Result<()> {
    let file = paths.log_file();
    if !file.exists() {
        bail!("no log yet at {}", file.display());
    }
    // In colour on a terminal; as written when it goes to a file or another program.
    let colour = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let mut level = 1u8;
    let mut show = |line: &str| {
        if colour {
            let (painted, now) = coloured_log_line(line, level);
            level = now;
            println!("{painted}");
        } else {
            println!("{line}");
        }
    };
    if let Some(id) = session.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        // A session id may be given in short, as elsewhere; a goal id is taken as it is.
        let id = open_store(paths).ok().and_then(|s| s.resolve_session(id).ok()).unwrap_or_else(|| id.to_string());
        let mut seen: Option<usize> = None;
        loop {
            let text = std::fs::read_to_string(&file)?;
            let mine = telemetry::lines_of(&text, &id);
            // The last few to begin with; after that, whatever is new.
            let from = match seen {
                None => mine.len().saturating_sub(lines),
                Some(n) => n.min(mine.len()),
            };
            for line in &mine[from..] {
                show(line);
            }
            seen = Some(mine.len());
            if !follow {
                if mine.is_empty() {
                    eprintln!("no lines for {id} in {}", file.display());
                }
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    // The last lines, and then, if asked to follow, each new one as it is written.
    let mut text = std::fs::read_to_string(&file)?;
    let all: Vec<&str> = text.lines().collect();
    for line in &all[all.len().saturating_sub(lines)..] {
        show(line);
    }
    if !follow {
        return Ok(());
    }
    let mut read = text.len() as u64;
    loop {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let size = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        if size < read {
            // The file was started afresh.
            read = 0;
        }
        if size > read {
            use std::io::{Read as _, Seek as _};
            let mut f = std::fs::File::open(&file)?;
            f.seek(std::io::SeekFrom::Start(read))?;
            text.clear();
            f.read_to_string(&mut text)?;
            // Only whole lines: one still being written waits for its end.
            let whole = text.rfind('\n').map(|at| at + 1).unwrap_or(0);
            text[..whole].lines().for_each(&mut show);
            read += whole as u64;
        }
    }
}
