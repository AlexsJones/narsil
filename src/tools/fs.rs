//! File tools: read, write, edit, list, glob, grep.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use super::{ToolCtx, ToolOutput, guard, opt_bool, opt_str, opt_u64, resolve, str_arg, vault_near};
use crate::obsidian::Vault;
use crate::remote::{self, Link};
use crate::util::floor_boundary;

const MAX_READ_BYTES: u64 = 50 * 1024 * 1024;
const MAX_LINE_CHARS: usize = 2000;

pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

/// Put on record which file a call is about, as it resolves now. The session
/// may move to another directory later, and a relative path would then point
/// somewhere else; the explorer shows where narsil has actually been.
fn on_record(ctx: &ToolCtx<'_>, path: &Path) {
    let state = serde_json::json!({ "path": crate::obsidian::lexical(path) });
    let _ = ctx.engine.store.tool_call_set_state(&ctx.session.id, ctx.call, &state);
}

pub async fn read_file(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    let input = &ctx.call.input;
    if let Some(far) = Far::of(ctx, str_arg(input, "path")?)? {
        on_record(ctx, Path::new(&far.shown));
        return Ok(match far.read(ctx).await? {
            Ok(bytes) => numbered(&bytes, input),
            Err(refusal) => refusal,
        });
    }
    let path = resolve(&ctx.session.cwd, str_arg(input, "path")?);
    guard(ctx.cfg, &path)?;
    on_record(ctx, &path);
    let meta = std::fs::metadata(&path).with_context(|| format!("{}", path.display()))?;
    if meta.is_dir() {
        return Ok(ToolOutput::err(format!("{} is a directory; use list_dir", path.display())));
    }
    if meta.len() > MAX_READ_BYTES {
        return Ok(too_large(&path.display().to_string(), meta.len()));
    }
    let bytes = std::fs::read(&path).with_context(|| format!("{}", path.display()))?;
    Ok(numbered(&bytes, input))
}

fn too_large(path: &str, bytes: u64) -> ToolOutput {
    ToolOutput::err(format!("{path} is {bytes} bytes, too large to read whole; use grep, or bash with head/tail/sed"))
}

/// A file's bytes as read_file answers with them: the lines asked for, numbered.
fn numbered(bytes: &[u8], input: &serde_json::Value) -> ToolOutput {
    if bytes.is_empty() {
        return ToolOutput::ok("[empty file]");
    }
    if looks_binary(bytes) {
        return ToolOutput::ok(format!("[binary file, {} bytes]", bytes.len()));
    }
    let text = String::from_utf8_lossy(bytes);
    let offset = opt_u64(input, "offset").unwrap_or(1).max(1) as usize;
    let limit = opt_u64(input, "limit").unwrap_or(2000).max(1) as usize;
    let total = text.lines().count();
    let mut out = String::new();
    let mut shown = 0;
    for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let line = if line.len() > MAX_LINE_CHARS {
            format!("{}… [line truncated]", &line[..floor_boundary(line, MAX_LINE_CHARS)])
        } else {
            line.to_string()
        };
        out.push_str(&format!("{:>6}\t{}\n", i + 1, line));
        shown += 1;
    }
    if shown == 0 {
        return ToolOutput::err(format!("offset {offset} is past the end of the file ({total} lines)"));
    }
    if offset - 1 + shown < total {
        out.push_str(&format!(
            "[lines {}-{} of {}; pass offset={} to continue]\n",
            offset,
            offset - 1 + shown,
            total,
            offset + shown
        ));
    }
    ToolOutput::ok(out)
}

pub async fn write_file(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    let input = &ctx.call.input;
    if let Some(far) = Far::of(ctx, str_arg(input, "path")?)? {
        on_record(ctx, Path::new(&far.shown));
        let content = str_arg(input, "content")?;
        return Ok(match far.write(ctx, content).await? {
            Ok(existed) => ToolOutput::ok(format!(
                "{} {} ({} lines, {} bytes)",
                if existed { "Overwrote" } else { "Created" },
                far.path,
                content.lines().count(),
                content.len()
            )),
            Err(refusal) => refusal,
        });
    }
    let path = resolve(&ctx.session.cwd, str_arg(input, "path")?);
    guard(ctx.cfg, &path)?;
    on_record(ctx, &path);
    let content = str_arg(input, "content")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let existed = path.exists();
    std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
    Ok(ToolOutput::ok(format!(
        "{} {} ({} lines, {} bytes)",
        if existed { "Overwrote" } else { "Created" },
        path.display(),
        content.lines().count(),
        content.len()
    )))
}

pub async fn edit_file(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    let input = &ctx.call.input;
    let old = str_arg(input, "old_string")?;
    let new = str_arg(input, "new_string")?;
    if old.is_empty() {
        bail!("old_string is empty; to create a file use write_file");
    }
    if old == new {
        bail!("old_string and new_string are identical");
    }
    let replace_all = opt_bool(input, "replace_all");
    if let Some(far) = Far::of(ctx, str_arg(input, "path")?)? {
        on_record(ctx, Path::new(&far.shown));
        let bytes = match far.read(ctx).await? {
            Ok(bytes) => bytes,
            Err(refusal) => return Ok(refusal),
        };
        let text = String::from_utf8(bytes).map_err(|_| anyhow!("reading {}: it is not UTF-8 text", far.path))?;
        let (updated, said) = match replaced(&text, old, new, replace_all, &far.path) {
            Ok(done) => done,
            Err(refusal) => return Ok(refusal),
        };
        return Ok(match far.write(ctx, &updated).await? {
            Ok(_) => ToolOutput::ok(said),
            Err(refusal) => refusal,
        });
    }
    let path = resolve(&ctx.session.cwd, str_arg(input, "path")?);
    guard(ctx.cfg, &path)?;
    on_record(ctx, &path);
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let (updated, said) = match replaced(&text, old, new, replace_all, &path.display().to_string()) {
        Ok(done) => done,
        Err(refusal) => return Ok(refusal),
    };
    std::fs::write(&path, updated).with_context(|| format!("writing {}", path.display()))?;
    Ok(ToolOutput::ok(said))
}

/// A file's text with the edit made and what to say of it, or why it cannot be made.
fn replaced(text: &str, old: &str, new: &str, replace_all: bool, path: &str) -> Result<(String, String), ToolOutput> {
    let count = text.matches(old).count();
    match count {
        0 => {
            return Err(ToolOutput::err(format!(
                "old_string was not found in {path}. It must match exactly, including indentation; read the file again."
            )));
        }
        n if n > 1 && !replace_all => {
            return Err(ToolOutput::err(format!(
                "old_string occurs {n} times in {path}. Add surrounding lines to make it unique, or set replace_all."
            )));
        }
        _ => {}
    }
    let updated = if replace_all { text.replace(old, new) } else { text.replacen(old, new, 1) };
    let said = format!(
        "Edited {path} ({} replacement{})",
        if replace_all { count } else { 1 },
        if replace_all && count != 1 { "s" } else { "" }
    );
    Ok((updated, said))
}

pub async fn list_dir(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    if let Some(far) = Far::of(ctx, opt_str(&ctx.call.input, "path").unwrap_or("."))? {
        return Ok(match far.list(ctx).await? {
            Ok(entries) => ToolOutput::ok(listing(&far.path, entries)),
            Err(refusal) => refusal,
        });
    }
    let path = resolve(&ctx.session.cwd, opt_str(&ctx.call.input, "path").unwrap_or("."));
    guard(ctx.cfg, &path)?;
    let vault = vault_near(ctx.cfg, &path);
    let mut entries: Vec<(String, bool, u64)> = Vec::new();
    for e in std::fs::read_dir(&path).with_context(|| format!("{}", path.display()))? {
        let e = e?;
        // What is closed in the vault is not listed either.
        if vault.as_ref().is_some_and(|v| v.closes(&e.path())) {
            continue;
        }
        let meta = e.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        entries.push((e.file_name().to_string_lossy().into_owned(), is_dir, meta.map(|m| m.len()).unwrap_or(0)));
    }
    Ok(ToolOutput::ok(listing(&path.display().to_string(), entries)))
}

/// A directory as list_dir answers with it: (name, whether a directory, bytes), directories first.
fn listing(path: &str, mut entries: Vec<(String, bool, u64)>) -> String {
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let total = entries.len();
    let mut out = format!("{path} ({total} entries)\n");
    for (name, is_dir, size) in entries.iter().take(1000) {
        if *is_dir {
            out.push_str(&format!("  {name}/\n"));
        } else {
            out.push_str(&format!("  {name}  ({size} bytes)\n"));
        }
    }
    if total > 1000 {
        out.push_str(&format!("  [... {} more]\n", total - 1000));
    }
    out
}

/// Walk a directory, leaving out `.git` and, when the walk reaches into the
/// Obsidian vault, the parts of it that are closed.
fn walker(base: &Path, vault: Option<Vault>) -> ignore::Walk {
    ignore::WalkBuilder::new(base)
        .hidden(false)
        .filter_entry(move |e| e.file_name() != ".git" && !vault.as_ref().is_some_and(|v| v.closes_as_written(e.path())))
        .build()
}

/// Where a walk starts, and the vault if the walk can reach it. Inside the
/// vault the start is given with links resolved, so that every entry under it
/// can be checked by its path.
fn walk_from(ctx: &ToolCtx<'_>, base: PathBuf) -> Result<(PathBuf, Option<Vault>)> {
    guard(ctx.cfg, &base)?;
    let vault = vault_near(ctx.cfg, &base);
    let base = vault.as_ref().map(|v| v.settle(&base)).unwrap_or(base);
    Ok((base, vault))
}

fn glob_matcher(pattern: &str) -> Result<globset::GlobMatcher> {
    Ok(globset::GlobBuilder::new(pattern.trim_start_matches("./"))
        .literal_separator(true)
        .build()
        .map_err(|e| anyhow!("bad glob pattern: {e}"))?
        .compile_matcher())
}

pub async fn glob(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    let input = &ctx.call.input;
    let pattern = str_arg(input, "pattern")?.to_string();
    if let Some(far) = Far::of(ctx, opt_str(input, "path").unwrap_or("."))? {
        let matcher = glob_matcher(&pattern)?;
        let mut hits: Vec<(i64, String)> = match far.files(ctx).await? {
            Ok(files) => files.into_iter().filter(|(_, rel)| matcher.is_match(rel)).collect(),
            Err(refusal) => return Ok(refusal),
        };
        if hits.is_empty() {
            return Ok(ToolOutput::ok("No files match."));
        }
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.0));
        let total = hits.len();
        let base = far.path.trim_end_matches('/');
        let mut out: String = hits.iter().take(200).map(|(_, rel)| format!("{base}/{rel}\n")).collect();
        if total > 200 {
            out.push_str(&format!("[{total} matches; showing the 200 most recently modified]\n"));
        }
        return Ok(ToolOutput::ok(out));
    }
    let (base, vault) = walk_from(ctx, resolve(&ctx.session.cwd, opt_str(input, "path").unwrap_or(".")))?;
    let found = tokio::task::spawn_blocking(move || -> Result<(Vec<PathBuf>, usize)> {
        let matcher = glob_matcher(&pattern)?;
        let mut hits: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for entry in walker(&base, vault).flatten() {
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let rel = entry.path().strip_prefix(&base).unwrap_or(entry.path());
            if matcher.is_match(rel) {
                let mtime = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
                hits.push((mtime, entry.path().to_path_buf()));
            }
        }
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.0));
        let total = hits.len();
        Ok((hits.into_iter().take(200).map(|h| h.1).collect(), total))
    })
    .await??;
    let (paths, total) = found;
    if paths.is_empty() {
        return Ok(ToolOutput::ok("No files match."));
    }
    let mut out: String = paths.iter().map(|p| format!("{}\n", p.display())).collect();
    if total > paths.len() {
        out.push_str(&format!("[{} matches; showing the {} most recently modified]\n", total, paths.len()));
    }
    Ok(ToolOutput::ok(out))
}

pub async fn grep(ctx: &ToolCtx<'_>) -> Result<ToolOutput> {
    let input = &ctx.call.input;
    let pattern = str_arg(input, "pattern")?;
    if let Some(far) = Far::of(ctx, opt_str(input, "path").unwrap_or("."))? {
        let max = opt_u64(input, "max_results").unwrap_or(100).clamp(1, 2000) as usize;
        return far.grep(ctx, pattern, opt_str(input, "glob"), opt_bool(input, "ignore_case"), max).await;
    }
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(opt_bool(input, "ignore_case"))
        .build()
        .map_err(|e| anyhow!("bad regular expression: {e}"))?;
    let (base, vault) = walk_from(ctx, resolve(&ctx.session.cwd, opt_str(input, "path").unwrap_or(".")))?;
    let filter = match opt_str(input, "glob") {
        Some(g) => Some(
            globset::GlobBuilder::new(g).build().map_err(|e| anyhow!("bad glob filter: {e}"))?.compile_matcher(),
        ),
        None => None,
    };
    let max = opt_u64(input, "max_results").unwrap_or(100).clamp(1, 2000) as usize;
    if !base.exists() {
        bail!("{} does not exist", base.display());
    }
    let (lines, truncated) = tokio::task::spawn_blocking(move || {
        let mut lines = Vec::new();
        let mut truncated = false;
        let files: Box<dyn Iterator<Item = PathBuf>> = if base.is_file() {
            Box::new(std::iter::once(base.clone()))
        } else {
            Box::new(
                walker(&base, vault)
                    .flatten()
                    .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
                    .map(|e| e.into_path()),
            )
        };
        'files: for file in files {
            if let Some(f) = &filter {
                let rel = file.strip_prefix(&base).unwrap_or(&file);
                if !f.is_match(rel) && !file.file_name().is_some_and(|n| f.is_match(n)) {
                    continue;
                }
            }
            if std::fs::metadata(&file).map(|m| m.len() > 5 * 1024 * 1024).unwrap_or(true) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&file) else { continue };
            if looks_binary(&bytes) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            for (i, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    if lines.len() >= max {
                        truncated = true;
                        break 'files;
                    }
                    let shown = if line.len() > 300 { &line[..floor_boundary(line, 300)] } else { line };
                    lines.push(format!("{}:{}: {}", file.display(), i + 1, shown.trim_end()));
                }
            }
        }
        (lines, truncated)
    })
    .await?;
    if lines.is_empty() {
        return Ok(ToolOutput::ok("No matches."));
    }
    let mut out = lines.join("\n");
    if truncated {
        out.push_str(&format!("\n[stopped at {max} matches; narrow the pattern or raise max_results]"));
    }
    Ok(ToolOutput::ok(out))
}

// ---- on another machine ---------------------------------------------------------

/// How long a file call on a host may take.
const FAR_PATIENCE: Duration = Duration::from_secs(120);

/// A path on the machine the session works on, when that is not this one:
/// each file tool then does its work there, through the host's own `sh`.
struct Far {
    link: Link,
    /// The path on the host.
    path: String,
    /// The same with the host's name in front, as narsil files and shows it.
    shown: String,
}

impl Far {
    /// None for a session that works on this machine.
    fn of(ctx: &ToolCtx<'_>, given: &str) -> Result<Option<Far>> {
        let Some((host, dir)) = remote::split(&ctx.session.cwd) else { return Ok(None) };
        if remote::crosses(&ctx.session.cwd, given) {
            bail!("this session works on {host}: a path on another machine cannot be reached from it");
        }
        let given = remote::split(given.trim()).map(|(_, path)| path).unwrap_or(given);
        let path = remote::resolve(dir, given);
        let link = Link::to(ctx.cfg, &ctx.engine.paths, host)?;
        Ok(Some(Far { shown: remote::join(host, &path), path, link }))
    }

    async fn run(&self, ctx: &ToolCtx<'_>, script: &str, input: Option<&[u8]>) -> Result<remote::Output> {
        self.link.run(script, input, FAR_PATIENCE, Some(ctx.cancel)).await
    }

    fn failed(&self, out: &remote::Output) -> ToolOutput {
        ToolOutput::err(out.why(&self.link.name))
    }

    /// The file's bytes, or what to answer instead.
    async fn read(&self, ctx: &ToolCtx<'_>) -> Result<Result<Vec<u8>, ToolOutput>> {
        let script = format!(
            "f={}\n\
             if [ -d \"$f\" ]; then echo D; exit 0; fi\n\
             if [ ! -e \"$f\" ]; then echo \"$f: No such file or directory\" >&2; exit 2; fi\n\
             s=$(wc -c < \"$f\") || exit 1\n\
             echo \"F $((s + 0))\"\n\
             if [ \"$s\" -le {MAX_READ_BYTES} ]; then cat < \"$f\"; fi",
            remote::word(&self.path)
        );
        let out = self.run(ctx, &script, None).await?;
        if !out.ok() {
            return Ok(Err(self.failed(&out)));
        }
        let split = out.stdout.iter().position(|b| *b == b'\n').unwrap_or(out.stdout.len());
        let head = String::from_utf8_lossy(&out.stdout[..split]).into_owned();
        if head == "D" {
            return Ok(Err(ToolOutput::err(format!("{} is a directory; use list_dir", self.path))));
        }
        let size: u64 = head.strip_prefix("F ").and_then(|n| n.trim().parse().ok()).ok_or_else(|| anyhow!("{} gave no answer about {}", self.link.name, self.path))?;
        if size > MAX_READ_BYTES {
            return Ok(Err(too_large(&self.path, size)));
        }
        let body = out.stdout.get(split + 1..).unwrap_or_default();
        if body.len() as u64 != size {
            bail!("reading {}: {} of {size} bytes arrived from {}", self.path, body.len(), self.link.name);
        }
        Ok(Ok(body.to_vec()))
    }

    /// Put `content` in the file, making the directories above it. Answers whether
    /// the file was there before. The bytes go to a file beside it first, so a
    /// connection that drops half-way leaves the file as it was.
    async fn write(&self, ctx: &ToolCtx<'_>, content: &str) -> Result<Result<bool, ToolOutput>> {
        let script = format!(
            "f={}\n\
             d=$(dirname \"$f\") && mkdir -p -- \"$d\" || exit 1\n\
             if [ -d \"$f\" ]; then echo \"$f is a directory\" >&2; exit 1; fi\n\
             if [ -e \"$f\" ]; then echo Overwrote; else echo Created; fi\n\
             t=\"$f.narsil-$$\"\n\
             if ( : > \"$t\" ) 2>/dev/null; then\n\
             cat > \"$t\" && cat \"$t\" > \"$f\"; r=$?; rm -f -- \"$t\"; [ \"$r\" -eq 0 ] || exit \"$r\"\n\
             else cat > \"$f\" || exit 1; fi\n\
             echo \"$(($(wc -c < \"$f\") + 0))\"",
            remote::word(&self.path)
        );
        let out = self.run(ctx, &script, Some(content.as_bytes())).await?;
        if !out.ok() {
            return Ok(Err(self.failed(&out)));
        }
        let text = out.text();
        let mut lines = text.lines();
        let existed = lines.next() == Some("Overwrote");
        let written: Option<usize> = lines.next().and_then(|n| n.trim().parse().ok());
        if written != Some(content.len()) {
            bail!("writing {}: {} holds {} bytes of the {} sent", self.path, self.link.name, written.map(|n| n.to_string()).unwrap_or_else(|| "an unknown number of".into()), content.len());
        }
        Ok(Ok(existed))
    }

    /// The directory's entries: (name, whether a directory, bytes).
    async fn list(&self, ctx: &ToolCtx<'_>) -> Result<Result<Vec<(String, bool, u64)>, ToolOutput>> {
        let script = format!(
            "d={}\n\
             if [ ! -e \"$d\" ]; then echo \"$d: No such file or directory\" >&2; exit 2; fi\n\
             if [ ! -d \"$d\" ]; then echo \"$d is not a directory\" >&2; exit 1; fi\n\
             cd -- \"$d\" && LC_ALL=C ls -lAn",
            remote::word(&self.path)
        );
        let out = self.run(ctx, &script, None).await?;
        if !out.ok() {
            return Ok(Err(self.failed(&out)));
        }
        Ok(Ok(out.text().lines().filter_map(ls_line).collect()))
    }

    /// Every file under the directory, as (when it was last changed, its path
    /// from there): what git would list where the directory is in a repository,
    /// and otherwise everything outside `.git`.
    async fn files(&self, ctx: &ToolCtx<'_>) -> Result<Result<Vec<(i64, String)>, ToolOutput>> {
        let script = format!(
            "cd -- {} || exit 1\n\
             if stat -c %Y . >/dev/null 2>&1; then st() {{ xargs -0 stat -c '%Y %n' --; }}; else st() {{ xargs -0 stat -f '%m %N' --; }}; fi\n\
             if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then git ls-files -z -co --exclude-standard; \
             else find . -name .git -prune -o -type f -print0; fi | st 2>/dev/null\n\
             true",
            remote::word(&self.path)
        );
        let out = self.run(ctx, &script, None).await?;
        if !out.ok() {
            return Ok(Err(self.failed(&out)));
        }
        let text = out.text();
        Ok(Ok(text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(when, path)| Some((when.parse().ok()?, path.trim_start_matches("./").to_string())))
            .collect()))
    }

    /// Search with the host's ripgrep, or its grep where it has none.
    async fn grep(&self, ctx: &ToolCtx<'_>, pattern: &str, only: Option<&str>, ignore_case: bool, max: usize) -> Result<ToolOutput> {
        let case = if ignore_case { " -i" } else { "" };
        let (rg_only, grep_only) = match only {
            Some(g) => (format!(" --glob {}", remote::quote(g)), format!(" --include={}", remote::quote(g))),
            None => (String::new(), String::new()),
        };
        let script = format!(
            "t={target}\n\
             if [ ! -e \"$t\" ]; then echo \"$t does not exist\" >&2; exit 2; fi\n\
             if command -v rg >/dev/null 2>&1; then echo rg; \
             rg -n --no-heading --with-filename --color never --hidden --glob '!.git'{case}{rg_only} -e {pattern} -- \"$t\" | head -n {more}\n\
             else echo grep; \
             grep -rnHIE{case}{grep_only} --exclude-dir=.git -e {pattern} -- \"$t\" | head -n {more}; fi\n\
             true",
            target = remote::word(&self.path),
            pattern = remote::quote(pattern),
            more = max + 1,
        );
        let out = self.run(ctx, &script, None).await?;
        if !out.ok() {
            return Ok(self.failed(&out));
        }
        let text = out.text();
        let mut lines = text.lines();
        let with = lines.next().unwrap_or_default().to_string();
        let found: Vec<&str> = lines.collect();
        let complaint = out.stderr.trim();
        if found.is_empty() && !complaint.is_empty() {
            return Ok(ToolOutput::err(format!("{with} on {}: {complaint}", self.link.name)));
        }
        if found.is_empty() {
            return Ok(ToolOutput::ok("No matches."));
        }
        let mut shown: Vec<String> =
            found.iter().take(max).map(|l| if l.len() > 400 { l[..floor_boundary(l, 400)].to_string() } else { l.trim_end().to_string() }).collect();
        if found.len() > max {
            shown.push(format!("[stopped at {max} matches; narrow the pattern or raise max_results]"));
        }
        if with == "grep" {
            shown.push(format!(
                "[{} has no ripgrep, so its grep searched: the pattern was read as a POSIX extended expression, and .gitignore was not followed]",
                self.link.name
            ));
        }
        Ok(ToolOutput::ok(shown.join("\n")))
    }
}

/// One line of `ls -lAn` in the C locale: (name, whether a directory, bytes).
/// None for the `total` line and anything that is not an entry.
fn ls_line(line: &str) -> Option<(String, bool, u64)> {
    let kind = line.chars().next()?;
    if !"-dlbcps".contains(kind) {
        return None;
    }
    // mode, links, owner, group, size, month, day, time or year, then the name.
    let mut rest = line;
    let mut fields = Vec::new();
    while fields.len() < 8 {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        fields.push(&rest[..end]);
        rest = &rest[end..];
        // A device has two numbers where a size would be: `1, 3`.
        if fields.len() == 5 && fields[4].ends_with(',') {
            rest = rest.trim_start();
            rest = &rest[rest.find(char::is_whitespace)?..];
        }
    }
    let name = rest.strip_prefix(' ').unwrap_or(rest);
    let name = if kind == 'l' { name.split(" -> ").next().unwrap_or(name) } else { name };
    (!name.is_empty()).then(|| (name.to_string(), kind == 'd', fields[4].parse().unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_from_another_machine_is_read_line_by_line() {
        let listed = "total 24\n\
                      drwxr-xr-x  3 1000 1000 4096 Dec  1 10:00 src\n\
                      -rw-r--r--  1 1000 1000  812 Dec  1  2025 Cargo.toml\n\
                      -rw-r--r--  1 1000 1000    0 Dec  1 10:00 two words.txt\n\
                      lrwxrwxrwx  1 1000 1000    9 Dec  1 10:00 latest -> build/out\n\
                      crw-rw-rw-  1 0    0    1, 3 Dec  1 10:00 null\n";
        let entries: Vec<_> = listed.lines().filter_map(ls_line).collect();
        assert_eq!(
            entries,
            vec![
                ("src".to_string(), true, 4096),
                ("Cargo.toml".to_string(), false, 812),
                ("two words.txt".to_string(), false, 0),
                ("latest".to_string(), false, 9),
                ("null".to_string(), false, 0),
            ]
        );
        assert_eq!(listing("/srv/app", entries).lines().take(3).collect::<Vec<_>>(), ["/srv/app (5 entries)", "  src/", "  Cargo.toml  (812 bytes)"]);
    }

    #[test]
    fn an_edit_is_made_once_unless_asked_for_everywhere() {
        let Ok((text, said)) = replaced("a b a", "b", "c", false, "/f") else { panic!("one match is replaced") };
        assert_eq!((text.as_str(), said.as_str()), ("a c a", "Edited /f (1 replacement)"));
        let refused = |r: Result<(String, String), ToolOutput>| r.err().map(|o| o.content).unwrap_or_default();
        assert!(refused(replaced("a b a", "a", "c", false, "/f")).contains("occurs 2 times"));
        assert_eq!(replaced("a b a", "a", "c", true, "/f").ok().map(|done| done.0).as_deref(), Some("c b c"));
        assert!(refused(replaced("a b a", "z", "c", false, "/f")).contains("was not found in /f"));
    }
}
