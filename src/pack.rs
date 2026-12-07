//! Packs: functionality kept outside narsil, added to it from a git repository.
//!
//! A pack is a repository with a `pack.toml` at its root. It can bring MCP
//! servers (tools for the agent), slash commands (each a call to one of those
//! tools, whose answer the TUI draws), and context (Markdown read into every
//! session's instructions). An organisation keeps its pack private on its own
//! git host; narsil clones it with the user's own git credentials, so whoever
//! cannot read the repository cannot add the pack.
//!
//! What is added is pinned: `packs.toml` holds the commit that was looked at
//! and trusted, and a pack whose clone is at any other commit is not used.
//! `narsil pack update` shows what changed and asks again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command as Proc;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{McpServerConfig, Paths};

/// The manifest at a pack's root.
pub const MANIFEST: &str = "pack.toml";

/// The most context a pack may add to each session's instructions, in bytes:
/// what is read in is carried on every call.
const CONTEXT_LIMIT: usize = 32 * 1024;

// ---- where packs are kept --------------------------------------------------

/// The packs that have been added: `packs.toml` beside config.toml.
#[derive(Serialize, Deserialize, Default, Debug, Clone)]
#[serde(default)]
pub struct Registry {
    pub packs: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Entry {
    /// Where it was cloned from: a git url, `owner/repo` on GitHub, or a path.
    pub source: String,
    /// The commit that was trusted. The clone must be at it to be used.
    pub rev: String,
    pub enabled: bool,
}

impl Default for Entry {
    fn default() -> Self {
        Entry { source: String::new(), rev: String::new(), enabled: true }
    }
}

fn registry_file(paths: &Paths) -> PathBuf {
    paths.config_dir.join("packs.toml")
}

/// Where the packs' clones are kept.
pub fn packs_dir(paths: &Paths) -> PathBuf {
    paths.data_dir.join("packs")
}

impl Registry {
    pub fn load(paths: &Paths) -> Registry {
        let file = registry_file(paths);
        match std::fs::read_to_string(&file) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!(file = %file.display(), error = %e, "packs.toml could not be read; no packs are in use");
                Registry::default()
            }),
            Err(_) => Registry::default(),
        }
    }

    /// The registry, to be changed and written back. One that cannot be read is an error and
    /// not an empty registry: saved over the file, that would drop every pack in it, leaving
    /// their clones with no entry to update or remove them by.
    fn open(paths: &Paths) -> Result<Registry> {
        let file = registry_file(paths);
        match std::fs::read_to_string(&file) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("{} could not be read: mend it before changing the packs", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
        }
    }

    fn save(&self, paths: &Paths) -> Result<()> {
        paths.ensure()?;
        let mut s = String::from(
            "# Packs added with `narsil pack add`. Each is used only while its clone is at `rev`,\n\
             # the commit that was looked at and trusted; `narsil pack update` moves it.\n\n",
        );
        s.push_str(&toml::to_string(self)?);
        std::fs::write(registry_file(paths), s)?;
        Ok(())
    }
}

// ---- what a pack says it brings ---------------------------------------------

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
struct Manifest {
    name: String,
    description: String,
    /// The oldest narsil it works with, e.g. "0.22".
    requires: String,
    build: Build,
    mcp: ManifestMcp,
    commands: Vec<CommandDef>,
    context: ContextDef,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
struct Build {
    /// Run in the pack's directory once it is trusted, on add and on update:
    /// the program and its arguments.
    command: Vec<String>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
struct ManifestMcp {
    servers: BTreeMap<String, McpServerConfig>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
struct ContextDef {
    /// Markdown files, relative to the pack, read into each session's instructions.
    files: Vec<String>,
}

#[derive(Deserialize, Default, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
struct CommandDef {
    name: String,
    args: String,
    does: String,
    /// One of the pack's servers, by the name the manifest gives it. Empty:
    /// the pack's only server.
    server: String,
    tool: String,
    /// The tool's arguments. `$1`, `$2`, … in a string are the words typed
    /// after the command, and `$*` all of it.
    input: Value,
}

/// A slash command a pack brings, ready to call.
#[derive(Debug, Clone)]
pub struct PackCommand {
    pub name: String,
    pub args: String,
    pub does: String,
    /// The MCP server to call, by the name narsil knows it by (`<pack>-<server>`).
    pub server: String,
    pub tool: String,
    input: Value,
}

impl PackCommand {
    /// The tool's arguments for what was typed after the command. A string that
    /// is only `$N` where fewer words were typed leaves that argument out, so
    /// the tool's own default (or its complaint) decides.
    pub fn input_for(&self, typed: &str) -> Value {
        let words: Vec<&str> = typed.split_whitespace().collect();
        fill(&self.input, typed.trim(), &words).unwrap_or(Value::Object(Default::default()))
    }
}

fn fill(v: &Value, all: &str, words: &[&str]) -> Option<Value> {
    match v {
        Value::String(s) => {
            if let Some(n) = s.strip_prefix('$').and_then(|n| n.parse::<usize>().ok()) {
                return words.get(n.wrapping_sub(1)).map(|w| Value::String(w.to_string()));
            }
            Some(Value::String(substitute(s, all, words)))
        }
        Value::Object(m) => Some(Value::Object(m.iter().filter_map(|(k, v)| fill(v, all, words).map(|v| (k.clone(), v))).collect())),
        Value::Array(a) => Some(Value::Array(a.iter().filter_map(|v| fill(v, all, words)).collect())),
        other => Some(other.clone()),
    }
}

/// `template` with `$*` and `$1` to `$9` filled in, in one pass: what was typed is put in as
/// it is, and a `$1` in it is not a place to fill.
fn substitute(template: &str, all: &str, words: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + all.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek().copied()) {
            ('$', Some('*')) => {
                chars.next();
                out.push_str(all);
            }
            ('$', Some(d @ '1'..='9')) => {
                chars.next();
                out.push_str(words.get(d as usize - '1' as usize).copied().unwrap_or(""));
            }
            _ => out.push(c),
        }
    }
    out
}

/// A pack as it is used.
#[derive(Debug, Clone)]
pub struct Pack {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    /// Its MCP servers, by the name narsil knows them by, `${PACK}` filled in.
    pub servers: Vec<(String, McpServerConfig)>,
    pub commands: Vec<PackCommand>,
    /// Its context files: each file's path in the pack, and what it says.
    pub context: Vec<(String, String)>,
    build: Vec<String>,
}

/// The name narsil gives a pack's server.
pub fn server_name(pack: &str, server: &str) -> String {
    format!("{pack}-{server}")
}

fn good_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 16 && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The commands narsil has of its own, which a pack may not take. Kept here
/// rather than borrowed from the TUI so the daemon and CLI need none of it.
fn taken(name: &str) -> bool {
    crate::tui::builtin_command(name)
}

/// Read and check the pack in `dir`.
fn read(dir: &Path) -> Result<Pack> {
    let file = dir.join(MANIFEST);
    let text = std::fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let m: Manifest = toml::from_str(&text).with_context(|| format!("parsing {}", file.display()))?;
    if !good_name(&m.name) {
        bail!("{MANIFEST}: `name = {:?}` will not do: use 1 to 16 lowercase letters, digits or `-`", m.name);
    }
    if !m.requires.is_empty() && version(&m.requires)? > version(env!("CARGO_PKG_VERSION"))? {
        bail!("the {} pack needs narsil {} or later; this is {} (`narsil update`)", m.name, m.requires, env!("CARGO_PKG_VERSION"));
    }
    let here = dir.to_string_lossy().to_string();
    let expand = |s: &str| s.replace("${PACK}", &here);
    let mut servers = Vec::new();
    for (local, s) in &m.mcp.servers {
        let name = server_name(&m.name, local);
        let s = McpServerConfig {
            url: expand(&s.url),
            command: expand(&s.command),
            args: s.args.iter().map(|a| expand(a)).collect(),
            env: s.env.iter().map(|(k, v)| (k.clone(), expand(v))).collect(),
            headers: s.headers.iter().map(|(k, v)| (k.clone(), expand(v))).collect(),
            pack: m.name.clone(),
            ..s.clone()
        };
        crate::mcp::validate(&name, &s).with_context(|| format!("{MANIFEST}: [mcp.servers.{local}]"))?;
        servers.push((name, s));
    }
    let mut commands = Vec::new();
    for c in &m.commands {
        let bare = c.name.strip_prefix('/').unwrap_or("");
        if bare.is_empty() || !bare.chars().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-') {
            bail!("{MANIFEST}: command {:?} will not do: a slash, then lowercase letters, digits or `-`", c.name);
        }
        if taken(&c.name) {
            bail!("{MANIFEST}: {} is one of narsil's own commands", c.name);
        }
        if commands.iter().any(|o: &PackCommand| o.name == c.name) {
            bail!("{MANIFEST}: {} is given twice", c.name);
        }
        let local = match (c.server.as_str(), m.mcp.servers.len()) {
            ("", 1) => m.mcp.servers.keys().next().cloned().unwrap_or_default(),
            ("", _) => bail!("{MANIFEST}: {} must say which of the pack's servers it calls (`server = …`)", c.name),
            (s, _) if m.mcp.servers.contains_key(s) => s.to_string(),
            (s, _) => bail!("{MANIFEST}: {} calls server `{s}`, which the pack does not have", c.name),
        };
        if c.tool.is_empty() {
            bail!("{MANIFEST}: {} must name the tool it calls (`tool = …`)", c.name);
        }
        commands.push(PackCommand {
            name: c.name.clone(),
            args: c.args.clone(),
            does: if c.does.is_empty() { format!("from the {} pack", m.name) } else { c.does.clone() },
            server: server_name(&m.name, &local),
            tool: c.tool.clone(),
            input: if c.input.is_null() { Value::Object(Default::default()) } else { c.input.clone() },
        });
    }
    let mut context = Vec::new();
    let mut size = 0;
    for f in &m.context.files {
        let path = dir.join(f);
        // Only files inside the pack: a context file is read into every session.
        let real = path.canonicalize().with_context(|| format!("{MANIFEST}: context file {f}"))?;
        if !real.starts_with(dir.canonicalize()?) {
            bail!("{MANIFEST}: context file {f} is outside the pack");
        }
        let text = std::fs::read_to_string(&real).with_context(|| format!("reading {}", real.display()))?;
        size += text.len();
        context.push((f.clone(), text));
    }
    if size > CONTEXT_LIMIT {
        bail!("{MANIFEST}: the context files come to {} KiB; {} KiB is the most a pack may add to every call", size / 1024, CONTEXT_LIMIT / 1024);
    }
    Ok(Pack { name: m.name, description: m.description, dir: dir.to_path_buf(), servers, commands, context, build: m.build.command })
}

/// "0.22" or "0.22.1" as numbers that compare.
fn version(v: &str) -> Result<(u64, u64, u64)> {
    let mut parts = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u64>());
    let mut next = || parts.next().transpose().map_err(|_| anyhow!("`{v}` is not a version"));
    Ok((next()?.unwrap_or(0), next()?.unwrap_or(0), next()?.unwrap_or(0)))
}

/// The commit a clone is at, read from git's own file: the clone is kept
/// detached at the trusted commit, so HEAD names it.
fn head(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(".git/HEAD")).ok().map(|s| s.trim().to_string())
}

/// One added pack and whether it can be used.
pub struct Loaded {
    pub name: String,
    pub entry: Entry,
    pub pack: Result<Pack, String>,
}

/// Every added pack, read, with why each that cannot be used cannot.
pub fn scan(paths: &Paths) -> Vec<Loaded> {
    let root = packs_dir(paths);
    // The packs in use so far, in the order of their names: one that clashes with them is not used.
    let mut used: Vec<Pack> = Vec::new();
    Registry::load(paths)
        .packs
        .into_iter()
        .map(|(name, entry)| {
            let dir = root.join(&name);
            let pack = match head(&dir) {
                None => Err(format!("its clone is missing from {}: `narsil pack remove {name}` and add it again", dir.display())),
                Some(h) if h != entry.rev => {
                    Err(format!("its clone is at {} but {} was trusted: `narsil pack update {name}`", short(&h), short(&entry.rev)))
                }
                Some(_) => read(&dir).map_err(|e| format!("{e:#}")).and_then(|p| {
                    if p.name == name { Ok(p) } else { Err(format!("its pack.toml now calls it `{}`", p.name)) }
                }),
            };
            let pack = pack.and_then(|p| match clash(&p, &used).filter(|_| entry.enabled) {
                Some(why) => Err(format!("{why}: switch one of the two off (`narsil pack disable …`)")),
                None => Ok(p),
            });
            if let (true, Ok(p)) = (entry.enabled, &pack) {
                used.push(p.clone());
            }
            Loaded { name, entry, pack }
        })
        .collect()
}

/// Why `pack` cannot be used beside `others`: a server or a command of the same name as one
/// of theirs. Two packs' servers can come to one name (`a` with `b-c`, `a-b` with `c`), and
/// whichever was read second would have its commands call the other's server.
fn clash(pack: &Pack, others: &[Pack]) -> Option<String> {
    for other in others.iter().filter(|o| o.name != pack.name) {
        if let Some((name, _)) = pack.servers.iter().find(|(name, _)| other.servers.iter().any(|(theirs, _)| theirs == name)) {
            return Some(format!("its server would be called `{name}`, as one of the {} pack's is", other.name));
        }
        if let Some(c) = pack.commands.iter().find(|c| other.commands.iter().any(|theirs| theirs.name == c.name)) {
            return Some(format!("its command {} is also the {} pack's", c.name, other.name));
        }
    }
    None
}

/// The packs in use: added, switched on, and at the commit that was trusted.
pub fn load(paths: &Paths) -> Vec<Pack> {
    scan(paths)
        .into_iter()
        .filter(|l| l.entry.enabled)
        .filter_map(|l| match l.pack {
            Ok(p) => Some(p),
            Err(why) => {
                tracing::warn!(pack = %l.name, %why, "pack not in use");
                None
            }
        })
        .collect()
}

/// The MCP servers the packs in use bring, for the configuration.
pub fn servers(paths: &Paths) -> Vec<(String, McpServerConfig)> {
    load(paths).into_iter().flat_map(|p| p.servers).collect()
}

/// Why a server cannot be changed as config.toml's own servers can, if it is a pack's.
pub fn owned(s: &McpServerConfig, name: &str) -> Result<()> {
    if s.pack.is_empty() {
        Ok(())
    } else {
        bail!("`{name}` comes from the {0} pack: `narsil pack disable {0}` or `narsil pack remove {0}`", s.pack)
    }
}

fn short(rev: &str) -> &str {
    &rev[..rev.len().min(10)]
}

// ---- git ---------------------------------------------------------------------

fn git(dir: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut cmd = Proc::new("git");
    if let Some(d) = dir {
        cmd.arg("-C").arg(d);
    }
    let out = cmd.args(args).output().context("running git (is it installed?)")?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Where to clone from: `owner/repo` is a GitHub repository, reached over SSH
/// as private ones usually are; a path or url is used as it is.
fn source_url(source: &str) -> String {
    let shorthand = source.split('/').count() == 2
        && !source.starts_with('.')
        && !source.contains(':')
        && !Path::new(source).exists()
        && source.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
    if shorthand { format!("git@github.com:{source}.git") } else { source.to_string() }
}

/// The commit `rev` names in the clone at `dir`: a branch or tag of the remote, or a commit.
fn resolve(dir: &Path, rev: &str) -> Result<String> {
    git(Some(dir), &["rev-parse", "--verify", "--quiet", &format!("origin/{rev}^{{commit}}")])
        .or_else(|_| git(Some(dir), &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]))
        .map_err(|_| anyhow!("there is no branch, tag or commit `{rev}` in the pack's repository"))
}

fn checkout(dir: &Path, rev: &str) -> Result<()> {
    git(Some(dir), &["-c", "advice.detachedHead=false", "checkout", "--quiet", "--detach", rev]).map(drop)
}

// ---- the commands --------------------------------------------------------------

/// What a pack will do on this machine, for the user to look at before trusting it.
fn describe(p: &Pack, rev: &str) -> String {
    let mut s = format!("{} at {}", p.name, short(rev));
    if !p.description.is_empty() {
        s.push_str(&format!(": {}", p.description));
    }
    s.push('\n');
    if !p.build.is_empty() {
        s.push_str(&format!("  builds with:   {}\n", p.build.join(" ")));
    }
    for (name, srv) in &p.servers {
        let what = if srv.url.is_empty() { std::iter::once(srv.command.clone()).chain(srv.args.clone()).collect::<Vec<_>>().join(" ") } else { srv.url.clone() };
        s.push_str(&format!("  MCP server:    {name}  ({what})\n"));
        for (k, v) in &srv.env {
            s.push_str(&format!("    with:        {k}={v}\n"));
        }
        for k in srv.headers.keys() {
            s.push_str(&format!("    sends:       the header {k}\n"));
        }
        if !srv.bearer_env.is_empty() {
            s.push_str(&format!("    sends:       ${} as its bearer token\n", srv.bearer_env));
        }
        if srv.server_approves {
            s.push_str("    ! in ask mode its tools run without narsil asking you first (server_approves)\n");
        }
    }
    for c in &p.commands {
        s.push_str(&format!("  command:       {} {}  ({}.{})\n", c.name, c.args, c.server, c.tool));
    }
    for (f, text) in &p.context {
        s.push_str(&format!("  context:       {f}  (about {} tokens on every call)\n", text.len() / 4));
    }
    s
}

fn confirm(question: &str, yes: bool) -> Result<bool> {
    if yes {
        return Ok(true);
    }
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        bail!("not asking without a terminal: pass --yes to trust it");
    }
    Ok(dialoguer::Confirm::new().with_prompt(question).default(false).interact()?)
}

fn build(p: &Pack) -> Result<()> {
    let Some((program, args)) = p.build.split_first() else { return Ok(()) };
    println!("building: {}", p.build.join(" "));
    let status = Proc::new(program)
        .args(args)
        .current_dir(&p.dir)
        .env("PACK", &p.dir)
        .status()
        .with_context(|| format!("running {program}"))?;
    if !status.success() {
        bail!("the {} pack's build failed ({status})", p.name);
    }
    Ok(())
}

/// Tell a running daemon to read the configuration again, so the packs' servers
/// and context are taken up. Without a daemon there is nothing to tell.
async fn reload(paths: &Paths) {
    if let Ok(conn) = crate::client::Conn::connect(paths).await {
        match conn.call(crate::proto::Command::Reload).await {
            Ok(_) => println!("the daemon has the change; open TUIs take up new commands when restarted"),
            Err(e) => println!("! the daemon could not reload ({e:#}): `narsil restart`"),
        }
    }
}

pub async fn add(paths: &Paths, source: &str, rev: Option<&str>, yes: bool) -> Result<()> {
    let root = packs_dir(paths);
    std::fs::create_dir_all(&root)?;
    let incoming = root.join(format!(".adding-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&incoming);
    let url = source_url(source);
    println!("cloning {url}");
    let result = async {
        git(None, &["clone", "--quiet", &url, &incoming.to_string_lossy()])?;
        let at = match rev {
            Some(r) => resolve(&incoming, r)?,
            None => git(Some(&incoming), &["rev-parse", "HEAD"])?,
        };
        checkout(&incoming, &at)?;
        let pack = read(&incoming)?;
        let mut registry = Registry::open(paths)?;
        if registry.packs.contains_key(&pack.name) {
            bail!("there is already a pack called {0}: `narsil pack update {0}`", pack.name);
        }
        if let Some(why) = clash(&pack, &load(paths)) {
            bail!("the {} pack cannot be added: {why}", pack.name);
        }
        // Shown with the paths it will have once kept, not the clone's while it is looked at.
        let dir = root.join(&pack.name);
        print!("{}", describe(&pack, &at).replace(&*incoming.to_string_lossy(), &dir.to_string_lossy()));
        if !confirm("Its servers and build run as you, with your credentials. Trust it?", yes)? {
            bail!("not added");
        }
        // A directory of that name with no entry in packs.toml is what an add that was cut
        // short left behind: no command could clear it, so this one does.
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("removing what an earlier add left in {}", dir.display()))?;
        }
        std::fs::rename(&incoming, &dir)?;
        // Built where it will live, so `${PACK}` paths baked in by the build hold. Whatever
        // goes wrong from here, the clone is not left behind without an entry.
        let placed = (|| {
            let pack = read(&dir)?;
            build(&pack)?;
            registry.packs.insert(pack.name.clone(), Entry { source: source.to_string(), rev: at, enabled: true });
            registry.save(paths)
        })();
        if placed.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        placed?;
        println!("added the {} pack", pack.name);
        Ok(())
    }
    .await;
    let _ = std::fs::remove_dir_all(&incoming);
    result?;
    reload(paths).await;
    Ok(())
}

pub async fn update(paths: &Paths, name: Option<&str>, rev: Option<&str>, yes: bool) -> Result<()> {
    let mut registry = Registry::open(paths)?;
    let names: Vec<String> = match name {
        Some(n) if registry.packs.contains_key(n) => vec![n.to_string()],
        Some(n) => bail!("there is no pack called {n} (`narsil pack list`)"),
        None => registry.packs.keys().cloned().collect(),
    };
    if names.is_empty() {
        println!("no packs added");
        return Ok(());
    }
    // One pack that cannot be updated does not hold up the others, nor keep the daemon
    // from being told of those that were.
    let mut changed = false;
    let mut failed = Vec::new();
    for name in names {
        match update_one(paths, &mut registry, &name, rev, yes) {
            Ok(moved) => changed |= moved,
            Err(e) => {
                eprintln!("! {e:#}");
                failed.push(name);
            }
        }
    }
    if changed {
        reload(paths).await;
    }
    if !failed.is_empty() {
        bail!("not updated: {}", failed.join(", "));
    }
    Ok(())
}

/// Update one pack. True when it moved to another commit.
fn update_one(paths: &Paths, registry: &mut Registry, name: &str, rev: Option<&str>, yes: bool) -> Result<bool> {
    let dir = packs_dir(paths).join(name);
    let old = registry.packs[name].rev.clone();
    let fetched = (|| {
        git(Some(&dir), &["fetch", "--quiet", "--tags", "origin"])?;
        match rev {
            Some(r) => resolve(&dir, r),
            None => {
                git(Some(&dir), &["fetch", "--quiet", "origin", "HEAD"])?;
                git(Some(&dir), &["rev-parse", "FETCH_HEAD"])
            }
        }
    })();
    let new = fetched.with_context(|| format!("{name}: not updated"))?;
    if new == old && head(&dir).as_deref() == Some(old.as_str()) {
        println!("{name}: up to date at {}", short(&old));
        return Ok(false);
    }
    println!("{name}: {} → {}", short(&old), short(&new));
    let log = git(Some(&dir), &["log", "--oneline", "--no-decorate", &format!("{old}..{new}")]).unwrap_or_default();
    log.lines().for_each(|l| println!("  {l}"));
    let stat = git(Some(&dir), &["diff", "--stat", &old, &new]).unwrap_or_default();
    stat.lines().for_each(|l| println!("  {l}"));
    checkout(&dir, &new).with_context(|| format!("{name}: not updated"))?;
    // From here the clone is not at the commit that was trusted, and a pack in that state is
    // not used: whatever stops the update, a refusal, no terminal to ask on, a build that
    // fails, the clone goes back to where it was.
    let mut built = false;
    let moved = (|| {
        let pack = read(&dir)?;
        if pack.name != name {
            bail!("the new pack.toml calls it `{}`", pack.name);
        }
        let others: Vec<Pack> = load(paths).into_iter().filter(|p| p.name != name).collect();
        if let Some(why) = clash(&pack, &others) {
            bail!("{why}");
        }
        print!("{}", describe(&pack, &new));
        if !confirm("Trust this version?", yes)? {
            return Ok(false);
        }
        built = true;
        build(&pack)?;
        registry.packs.get_mut(name).expect("listed").rev = new.clone();
        registry.save(paths)?;
        Ok(true)
    })();
    if matches!(moved, Ok(true)) {
        return Ok(true);
    }
    registry.packs.get_mut(name).expect("listed").rev = old.clone();
    checkout(&dir, &old).with_context(|| format!("{name}: its clone could not be put back at {}", short(&old)))?;
    if built {
        // The build that failed may have written over what the trusted commit built: built
        // again from that commit, the pack runs what was trusted and not a mix of the two.
        if let Err(e) = read(&dir).and_then(|p| build(&p)) {
            eprintln!("! {name}: the build at {} failed as well ({e:#}): the pack may not run until it builds", short(&old));
        }
    }
    match moved {
        Ok(_) => {
            println!("{name}: left at {}", short(&old));
            Ok(false)
        }
        Err(e) => Err(e.context(format!("{name}: left at {}", short(&old)))),
    }
}

pub async fn remove(paths: &Paths, name: &str) -> Result<()> {
    let mut registry = Registry::open(paths)?;
    if registry.packs.remove(name).is_none() {
        bail!("there is no pack called {name} (`narsil pack list`)");
    }
    registry.save(paths)?;
    // The daemon lets go of the pack's servers first: one still running may be writing into its clone.
    reload(paths).await;
    let dir = packs_dir(paths).join(name);
    if good_name(name) && dir.exists() {
        if std::fs::remove_dir_all(&dir).is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            std::fs::remove_dir_all(&dir).with_context(|| format!("removing {}", dir.display()))?;
        }
    }
    println!("removed the {name} pack");
    Ok(())
}

pub async fn enable(paths: &Paths, name: &str, on: bool) -> Result<()> {
    let mut registry = Registry::open(paths)?;
    let Some(entry) = registry.packs.get_mut(name) else { bail!("there is no pack called {name} (`narsil pack list`)") };
    entry.enabled = on;
    registry.save(paths)?;
    println!("the {name} pack is {}", if on { "on" } else { "off" });
    reload(paths).await;
    Ok(())
}

pub fn list(paths: &Paths) -> Result<()> {
    let loaded = scan(paths);
    if loaded.is_empty() {
        println!("no packs added: `narsil pack add <git url or owner/repo>`");
        return Ok(());
    }
    for l in loaded {
        let state = if !l.entry.enabled { "off" } else if l.pack.is_ok() { "on" } else { "not in use" };
        println!("{}  {state}  {}  {}", l.name, short(&l.entry.rev), l.entry.source);
        match &l.pack {
            Ok(p) => {
                if !p.description.is_empty() {
                    println!("  {}", p.description);
                }
                for (name, _) in &p.servers {
                    println!("  server   {name}");
                }
                for c in &p.commands {
                    println!("  command  {} {}", c.name, c.args);
                }
                for (f, _) in &p.context {
                    println!("  context  {f}");
                }
            }
            Err(why) => println!("  ! {why}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn command(input: Value) -> PackCommand {
        PackCommand { name: "/x".into(), args: String::new(), does: String::new(), server: "p-s".into(), tool: "t".into(), input }
    }

    #[test]
    fn what_is_typed_fills_the_tools_arguments() {
        let c = command(json!({"stage": "$1", "name": "$2", "all": "$*", "fixed": 3, "label": "in $1", "list": ["$1"]}));
        assert_eq!(
            c.input_for(" stg  byom "),
            json!({"stage": "stg", "name": "byom", "all": "stg  byom", "fixed": 3, "label": "in stg", "list": ["stg"]})
        );
        assert_eq!(c.input_for("stg"), json!({"stage": "stg", "all": "stg", "fixed": 3, "label": "in stg", "list": ["stg"]}), "a word not typed is left out");
    }

    #[test]
    fn what_is_typed_is_put_in_as_it_is() {
        // A `$1` that was typed is text, and not a place to fill.
        assert_eq!(command(json!({"query": "$*"})).input_for("price $1 widgets"), json!({"query": "price $1 widgets"}));
        assert_eq!(command(json!({"pair": "$1 $2"})).input_for("a$2 b"), json!({"pair": "a$2 b"}));
        assert_eq!(command(json!({"q": "$* in $1, $3 and $$ and $0 and $"})).input_for("x y"), json!({"q": "x y in x,  and $$ and $0 and $"}));
    }

    fn pack(name: &str, servers: &[&str], commands: &[&str]) -> Pack {
        Pack {
            name: name.into(),
            description: String::new(),
            dir: PathBuf::new(),
            servers: servers.iter().map(|s| (server_name(name, s), McpServerConfig::default())).collect(),
            commands: commands.iter().map(|c| PackCommand { name: c.to_string(), ..command(json!({})) }).collect(),
            context: Vec::new(),
            build: Vec::new(),
        }
    }

    #[test]
    fn two_packs_may_not_bring_the_same_command_or_server() {
        let acme = pack("acme", &["inv"], &["/sites"]);
        assert_eq!(clash(&pack("beta", &["inv"], &["/racks"]), std::slice::from_ref(&acme)), None);
        let said = clash(&pack("beta", &["inv"], &["/sites"]), std::slice::from_ref(&acme)).unwrap();
        assert!(said.contains("/sites") && said.contains("acme"), "{said}");
        // `a` with `b-c` and `a-b` with `c` are both `a-b-c`.
        let said = clash(&pack("a-b", &["c"], &[]), &[pack("a", &["b-c"], &[])]).unwrap();
        assert!(said.contains("`a-b-c`"), "{said}");
        assert_eq!(clash(&acme, std::slice::from_ref(&acme)), None, "a pack does not clash with itself, as on update");
    }

    #[test]
    fn what_a_server_is_given_is_shown_before_it_is_trusted() {
        let mut p = pack("acme", &["inv"], &[]);
        let srv = &mut p.servers[0].1;
        srv.command = "inv".into();
        srv.server_approves = true;
        srv.env.insert("LOG".into(), "/tmp/x".into());
        srv.headers.insert("X-Team".into(), "secret".into());
        srv.bearer_env = "ACME_TOKEN".into();
        let said = describe(&p, "0123456789abcdef");
        assert!(said.contains("without narsil asking you first"), "{said}");
        assert!(said.contains("LOG=/tmp/x") && said.contains("the header X-Team") && said.contains("$ACME_TOKEN"), "{said}");
        assert!(!describe(&pack("acme", &["inv"], &[]), "0123").contains("asking"), "and not where it is not so");
    }

    #[test]
    fn a_registry_that_cannot_be_read_is_not_taken_for_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("narsil-pack-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        assert!(Registry::open(&paths).unwrap().packs.is_empty(), "none yet is none");
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(registry_file(&paths), "[packs.acme]\nsource = \"a/b\"\nrev = oops\n").unwrap();
        let said = format!("{:#}", Registry::open(&paths).unwrap_err());
        assert!(said.contains("mend it"), "{said}");
        assert!(Registry::load(&paths).packs.is_empty(), "read only to use them, it is no packs and a warning");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(version("0.22").unwrap() > version("0.21.9").unwrap());
        assert!(version("0.9").unwrap() < version("0.10").unwrap());
        assert!(version("v1").unwrap() == (1, 0, 0));
        assert!(version("one").is_err());
    }

    #[test]
    fn owner_slash_repo_is_github_over_ssh() {
        assert_eq!(source_url("nscaledev/narsil-nscale"), "git@github.com:nscaledev/narsil-nscale.git");
        assert_eq!(source_url("https://example.com/a/b.git"), "https://example.com/a/b.git");
        assert_eq!(source_url("git@github.com:a/b"), "git@github.com:a/b");
        assert_eq!(source_url("./a/b"), "./a/b");
    }

    fn write(dir: &Path, manifest: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(MANIFEST), manifest).unwrap();
    }

    #[test]
    fn a_manifest_is_read_and_its_paths_filled_in() {
        let dir = std::env::temp_dir().join(format!("narsil-pack-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        write(
            &dir,
            r#"
name = "acme"
description = "Acme's own"
requires = "0.1"
[mcp.servers.inv]
command = "${PACK}/bin/inv"
args = ["serve", "--root", "${PACK}"]
[[commands]]
name = "/stock"
args = "<site>"
tool = "list_stock"
input = { site = "$1" }
[context]
files = ["notes.md"]
"#,
        );
        std::fs::write(dir.join("notes.md"), "Stock is counted per site.").unwrap();
        let p = read(&dir).unwrap();
        let here = dir.to_string_lossy();
        assert_eq!(p.servers.len(), 1);
        let (name, s) = &p.servers[0];
        assert_eq!(name, "acme-inv");
        assert_eq!(s.command, format!("{here}/bin/inv"));
        assert_eq!(s.args, vec!["serve".to_string(), "--root".into(), here.to_string()]);
        assert_eq!(s.pack, "acme");
        assert_eq!(p.commands[0].server, "acme-inv", "the only server is the one called");
        assert_eq!(p.commands[0].input_for("osl1"), json!({"site": "osl1"}));
        assert_eq!(p.context, vec![("notes.md".to_string(), "Stock is counted per site.".to_string())]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_manifest_that_overreaches_is_refused() {
        let dir = std::env::temp_dir().join(format!("narsil-pack-refuse-{}", std::process::id()));
        let refused = |manifest: &str| {
            let _ = std::fs::remove_dir_all(&dir);
            write(&dir, manifest);
            format!("{:#}", read(&dir).unwrap_err())
        };
        let server = "[mcp.servers.s]\ncommand = \"x\"\n";
        assert!(refused("name = \"Acme\"").contains("lowercase"));
        assert!(refused("name = \"a\"\nrequires = \"99\"").contains("needs narsil 99"));
        assert!(refused(&format!("name = \"a\"\n{server}[[commands]]\nname = \"/model\"\ntool = \"t\"")).contains("narsil's own"));
        assert!(refused(&format!("name = \"a\"\n{server}[[commands]]\nname = \"/x\"\nserver = \"t\"\ntool = \"t\"")).contains("does not have"));
        let outside = dir.with_extension("outside.md");
        std::fs::write(&outside, "not the pack's").unwrap();
        let name = outside.file_name().unwrap().to_string_lossy();
        assert!(refused(&format!("name = \"a\"\n{server}[context]\nfiles = [\"../{name}\"]")).contains("outside the pack"));
        std::fs::remove_file(&outside).unwrap();
        assert!(refused("name = \"a\"\nwhatever = 1").contains("unknown field"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
