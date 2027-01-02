//! Slash commands in the window, and the sheets they open. A command is typed
//! where a message is, as in the TUI, and means the same thing here: this is
//! where the window answers each one from the same parts of narsil the TUI
//! answers it from.
//!
//! A sheet is what the TUI calls a window over the conversation: the models to
//! choose from, what a session used, the packs. It is described here as blocks
//! (figures, bars, tables, lists) and drawn by the web view, which decides
//! nothing: what a click on a row does is itself a command, sent back here.
//! Commands the user never types begin `//`.

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tauri::AppHandle;

use super::{Desk, Talk, native, packs, session_row};
use crate::config::Config;
use crate::proto::{Command, ProviderModels};
use crate::telemetry::fmt_ms;
use crate::tui::{complete, quick};
use crate::usage::Tokens;
use crate::util::{first_line, fmt_age, fmt_tokens};

/// The commands the window answers itself, by every name they go by.
#[cfg(test)]
pub(super) const ANSWERED: &[&str] = &[
    "/phone",
    "/help", "/?", "/model", "/models", "/provider", "/providers", "/usage", "/stats", "/trace", "/packs", "/sessions", "/resume", "/goals",
    "/goal", "/memory", "/mem", "/remember", "/forget", "/mcp", "/agents", "/doctor", "/continue", "/c", "/resend", "/compact", "/pause", "/auto", "/ask",
    "/title", "/reload", "/new", "/clearsession", "/clear", "/cd", "/quit", "/exit", "/q", "/theme", "/logs", "/config", "/keys", "/budget",
    "/cleargoal", "/back", "/daemonrestart", "/panel", "/files", "/ssh", "/vault", "/kubeconfig", "/kubenodes", "/k8snodes", "/voice",
    "/setup", "/wizard",
];

/// The commands of the TUI that the window does not have yet. The list is here
/// to be emptied: a test holds every command to be in this one or the one above.
pub(super) const NOT_YET: &[&str] = &[];

// ---- what a sheet is made of ---------------------------------------------------

pub(super) fn sheet(id: &str, title: &str, blocks: Vec<Value>) -> Value {
    json!({ "sheet": { "id": id, "title": title, "blocks": blocks } })
}

fn flash(text: impl Into<String>) -> Value {
    json!({ "flash": text.into() })
}

/// A few numbers that matter most, side by side.
fn figures(items: Vec<(&str, String)>) -> Value {
    json!({ "type": "figures", "items": items.into_iter().map(|(label, value)| json!({ "label": label, "value": value })).collect::<Vec<_>>() })
}

/// Rows of a label, a bar `part` of the way across (0 to 1), and what it stands for.
fn bars(title: &str, rows: Vec<(String, String, f64)>) -> Value {
    json!({
        "type": "bars",
        "title": title,
        "rows": rows.into_iter().map(|(label, value, part)| json!({ "label": label, "value": value, "part": part.clamp(0.0, 1.0) })).collect::<Vec<_>>(),
    })
}

/// A table. The first column is text; the others are figures, set to the right.
fn table(title: &str, columns: &[&str], rows: Vec<Vec<String>>) -> Value {
    json!({ "type": "table", "title": title, "columns": columns, "rows": rows })
}

pub(super) fn text(title: &str, body: impl Into<String>, mono: bool) -> Value {
    json!({ "type": "text", "title": title, "text": body.into(), "mono": mono })
}

pub(super) fn list(title: &str, items: Vec<Value>) -> Value {
    json!({ "type": "list", "title": title, "items": items })
}

/// Themes to choose among, each shown in its own colours.
fn swatches(title: &str, items: Vec<Value>) -> Value {
    json!({ "type": "swatches", "title": title, "items": items })
}

fn part(of: i64, whole: i64) -> f64 {
    if whole <= 0 { 0.0 } else { of as f64 / whole as f64 }
}

fn token_row(name: String, t: &Tokens) -> Vec<String> {
    vec![name, t.calls.to_string(), fmt_tokens(t.input()), format!("{}%", t.cached_pct()), fmt_tokens(t.output)]
}

// ---- the sheets ------------------------------------------------------------------

/// The models to choose from: every provider's, or one's. A click uses the model
/// in the session; the buttons beside it keep it for new sessions or for subagents.
async fn models(desk: &Desk, app: &AppHandle, only: Option<&str>, filter: &str) -> Result<Value> {
    let found = desk.conn(app).await?.call(Command::Models).await?;
    let providers: Vec<ProviderModels> = serde_json::from_value(found["providers"].clone())?;
    let (default, subagent) = (found["default"].as_str().unwrap_or(""), found["subagent"].as_str().unwrap_or(""));
    let in_use = match &desk.talk.lock().await.session {
        Some(s) => s.model.clone(),
        None => desk.pending_model.lock().await.clone().unwrap_or_else(|| default.to_string()),
    };
    let mut blocks = Vec::new();
    for p in providers.iter().filter(|p| only.is_none_or(|o| o == p.name)) {
        if !p.error.is_empty() {
            blocks.push(text(&p.name, format!("Its models could not be listed: {}", p.error), false));
            continue;
        }
        let items = p
            .models
            .iter()
            .map(|m| {
                let id = format!("{}/{m}", p.name);
                let mut badges = Vec::new();
                if id == default {
                    badges.push("new sessions");
                }
                if id == subagent {
                    badges.push("subagents");
                }
                json!({
                    "title": m,
                    "badge": badges.join(" · "),
                    "on": id == in_use,
                    "run": format!("/model {id}"),
                    "actions": [
                        { "label": "For new sessions", "run": format!("//default-model {id}") },
                        { "label": "For subagents", "run": format!("//subagent-model {id}") },
                    ],
                })
            })
            .collect();
        blocks.push(list(&p.name, items));
    }
    if blocks.is_empty() {
        blocks.push(text("", "No provider is set up. `narsil setup` adds one.", false));
    }
    let mut made = sheet("models", "Models", blocks);
    made["sheet"]["filter"] = json!(filter);
    made["sheet"]["hint"] = json!("Click a model to use it in this session.");
    Ok(made)
}

async fn providers(desk: &Desk, app: &AppHandle) -> Result<Value> {
    let found = desk.conn(app).await?.call(Command::Models).await?;
    let providers: Vec<ProviderModels> = serde_json::from_value(found["providers"].clone())?;
    let items = providers
        .iter()
        .map(|p| {
            json!({
                "title": p.name,
                "sub": if p.error.is_empty() { p.base_url.clone() } else { format!("{}\n{}", p.base_url, p.error) },
                "badge": if p.error.is_empty() { format!("{} models", p.models.len()) } else { "unreachable".to_string() },
                "bad": !p.error.is_empty(),
                "run": format!("/provider {}", p.name),
            })
        })
        .collect();
    Ok(sheet("providers", "Providers", vec![list("", items), text("", "Providers are kept in config.toml; `narsil setup` adds one.", false)]))
}

/// A figure with a line under it saying what it is made of, and a colour when
/// it is good news or bad.
fn figure(label: &str, value: String, sub: String, tone: &str) -> Value {
    json!({ "label": label, "value": value, "sub": sub, "tone": tone })
}

fn figures_of(items: Vec<Value>) -> Value {
    json!({ "type": "figures", "items": items })
}

/// One bar shared out among its parts, each named beneath it with its figure:
/// how a whole divides. Parts of nothing are left out.
fn meter(title: &str, caption: impl Into<String>, parts: Vec<(String, String, i64)>) -> Value {
    let whole: i64 = parts.iter().map(|(_, _, n)| (*n).max(0)).sum();
    json!({
        "type": "meter",
        "title": title,
        "caption": caption.into(),
        "parts": parts.into_iter().filter(|(_, _, n)| *n > 0).map(|(label, value, n)| json!({ "label": label, "value": value, "part": part(n, whole) })).collect::<Vec<_>>(),
    })
}

/// A row of a table with more to it: a bar behind its first cell for how it
/// compares with the others, what a click runs, and lines that unfold beneath it.
fn row_of(cells: Vec<String>, part: f64, more: Vec<String>, run: Option<String>) -> Value {
    json!({ "cells": cells, "part": part.clamp(0.0, 1.0), "more": more, "run": run })
}

/// A part of a sheet that folds away under its heading.
fn fold(title: &str, open: bool, blocks: Vec<Value>) -> Value {
    json!({ "type": "fold", "title": title, "open": open, "blocks": blocks })
}

/// A command for the reader to run somewhere else. It is never left inside a sentence: it
/// stands alone, whole, with a button that copies it.
fn command_block(what: &str, command: &str) -> Value {
    json!({ "type": "command", "title": what, "command": command })
}

fn caption(body: impl Into<String>) -> Value {
    json!({ "type": "text", "title": "", "text": body.into(), "mono": false, "quiet": true })
}

fn pct(of: i64, whole: i64) -> String {
    if whole <= 0 { "0%".into() } else { format!("{}%", of * 100 / whole) }
}

/// What was sent on a set of calls, as a row: its share of `most` behind the
/// name, and unfolding to how the input divides and how long the model took.
fn token_line(name: String, t: &Tokens, most: i64) -> Value {
    let mut more = vec![format!(
        "Sent {}: {} read from cache, {} written to it, {} new",
        fmt_tokens(t.input()),
        fmt_tokens(t.cache_read),
        fmt_tokens(t.cache_write),
        fmt_tokens(t.fresh)
    )];
    if t.calls > 0 {
        more.push(format!("{} waiting on the model, {} a call", fmt_ms(t.model_ms), fmt_ms(t.model_ms / t.calls)));
    }
    if t.estimated {
        more.push("Partly narsil's own estimate: a backend reported no counts.".into());
    }
    row_of(token_row(name, t), part(t.input() + t.output, most), more, None)
}

/// What the session and its subagents have used.
async fn usage(desk: &Desk) -> Result<Value> {
    let Some(session) = desk.talk.lock().await.session.clone() else { return Ok(flash("no session open yet")) };
    let cfg = Config::load(&desk.paths)?;
    let root = desk.store.require_session(&session.root_id)?;
    let r = crate::usage::report(&desk.store, &cfg, &root)?;
    let t = &r.total;
    if t.calls == 0 {
        return Ok(sheet("usage", "Tokens this session has used", vec![text("", "Nothing has been sent to a model in this session yet.", false)]));
    }
    let mut blocks = vec![figures_of(vec![
        figure("Sent", fmt_tokens(t.input()), format!("over {} call{}", t.calls, if t.calls == 1 { "" } else { "s" }), ""),
        figure(
            "Read from cache",
            format!("{}%", t.cached_pct()),
            format!("{} of what was sent", fmt_tokens(t.cache_read)),
            if t.cached_pct() >= 50 { "good" } else { "" },
        ),
        figure("Written", fmt_tokens(t.output), "by the model".into(), ""),
        figure("Waiting on the model", fmt_ms(t.model_ms), format!("{} a call", fmt_ms(t.model_ms / t.calls.max(1))), ""),
    ])];
    blocks.push(meter(
        "What was sent",
        "Input read from a cache is billed at a fraction of new input, so the more of the bar it takes the better.",
        vec![
            ("Read from cache".into(), fmt_tokens(t.cache_read), t.cache_read),
            ("Written to cache".into(), fmt_tokens(t.cache_write), t.cache_write),
            ("New".into(), fmt_tokens(t.fresh), t.fresh),
        ],
    ));
    if r.context > 0 {
        blocks.push(meter(
            &format!("What a call carries now: {}", fmt_tokens(r.context)),
            "Every call sends all of this again. /compact shortens the conversation's part of it.",
            r.parts.iter().map(|(name, n)| (name.to_string(), fmt_tokens(*n), *n)).collect(),
        ));
    }
    if !r.tool_results.is_empty() {
        let top = r.tool_results.iter().map(|(_, n)| *n).max().unwrap_or(0);
        let rows = r.tool_results.iter().map(|(name, n)| (name.clone(), fmt_tokens(*n), part(*n, top))).collect();
        blocks.push(bars("Tool results taking the most room in it", rows));
    }
    let columns = ["", "Calls", "Sent", "Cached", "Written"];
    let whole = t.input() + t.output;
    if r.subagent_count > 0 {
        let who = vec![token_line("This session".into(), &r.own, whole), token_line(format!("{} subagents", r.subagent_count), &r.subagents, whole)];
        blocks.push(table("Who used it", &columns, vec![]).tap_rows(who));
    }
    if r.by_model.len() > 1 || r.subagent_count > 0 {
        blocks.push(table("By model", &columns, vec![]).tap_rows(r.by_model.iter().map(|(m, t)| token_line(m.clone(), t, whole)).collect()));
    } else if let Some((model, _)) = r.by_model.first() {
        blocks.push(caption(format!("All of it on {model}.")));
    }
    if !r.requests.is_empty() {
        let most = r.requests.iter().map(|q| q.tokens.input() + q.tokens.output).max().unwrap_or(0);
        let rows: Vec<Value> = r.requests.iter().rev().map(|q| token_line(first_line(&q.title, 70), &q.tokens, most)).collect();
        let count = rows.len();
        let by_request = table("", &columns, vec![]).tap_rows(rows);
        blocks.push(fold(&format!("By request · {count}"), count <= 8, vec![caption("Latest first. A row unfolds to how its input divides."), by_request]));
    }
    if r.unrecorded > 0 {
        blocks.push(caption(format!("{} more were used before narsil kept a record of each call.", fmt_tokens(r.unrecorded))));
    }
    if t.estimated {
        blocks.push(caption("Some of this is narsil's own estimate: a backend reported no counts."));
    }
    Ok(sheet("usage", "Tokens this session has used", blocks))
}

/// Rows put in a table that was made without any: the rows that are more than cells.
trait TapRows {
    fn tap_rows(self, rows: Vec<Value>) -> Value;
}

impl TapRows for Value {
    fn tap_rows(mut self, rows: Vec<Value>) -> Value {
        self["rows"] = json!(rows);
        self
    }
}

fn span_took(s: &crate::store::SpanRow, now: i64) -> i64 {
    s.dur_ms.unwrap_or_else(|| (now - s.start_ms).max(0))
}

fn typical(times: &mut [i64], at: f64) -> i64 {
    times.sort_unstable();
    if times.is_empty() { 0 } else { times[(((times.len() - 1) as f64) * at).round() as usize] }
}

/// The calls of one kind, gathered by what was called: a row each, the one
/// that took the most time first, unfolding to its slowest calls. A click on
/// a row opens the trace at the slowest of them.
fn calls_by_name(spans: &[crate::store::SpanRow], kind: &str, now: i64) -> Vec<Value> {
    let mut names: Vec<&str> = Vec::new();
    for s in spans.iter().filter(|s| s.kind == kind) {
        if !names.contains(&s.what.as_str()) {
            names.push(&s.what);
        }
    }
    let mut groups: Vec<(i64, Value)> = names
        .into_iter()
        .map(|name| {
            let mut group: Vec<&crate::store::SpanRow> = spans.iter().filter(|s| s.kind == kind && s.what == name).collect();
            let mut times: Vec<i64> = group.iter().map(|s| span_took(s, now)).collect();
            let total: i64 = times.iter().sum();
            let failed = group.iter().filter(|s| !s.ok && s.dur_ms.is_some()).count();
            group.sort_by_key(|s| std::cmp::Reverse(span_took(s, now)));
            let mut cells = vec![
                if name.is_empty() { kind.replace('_', " ") } else { name.to_string() },
                group.len().to_string(),
                if failed > 0 { failed.to_string() } else { String::new() },
                fmt_ms(typical(&mut times, 0.5)),
                fmt_ms(typical(&mut times, 0.95)),
                fmt_ms(total),
            ];
            let more: Vec<String> = if kind == "model_call" {
                let sum = |key: &str| group.iter().map(|s| s.num(key)).sum::<i64>();
                cells.push(format!("{} / {}", fmt_tokens(sum("input_tokens")), fmt_tokens(sum("output_tokens"))));
                let mut first: Vec<i64> = group.iter().map(|s| s.num("ttft_ms")).filter(|t| *t > 0).collect();
                let mut more = vec![format!("{} read from cache of {} sent", fmt_tokens(sum("cache_read")), fmt_tokens(sum("input_tokens")))];
                if !first.is_empty() {
                    let worst = first.iter().copied().max().unwrap_or(0);
                    more.push(format!("First word after {} typically, {} at worst", fmt_ms(typical(&mut first, 0.5)), fmt_ms(worst)));
                }
                more
            } else {
                group.iter().take(3).map(|s| format!("{}  {}", fmt_ms(span_took(s, now)), first_line(&crate::secrets::kept(&s.text("summary")), 110))).collect()
            };
            (total, json!({ "cells": cells, "more": more, "run": group.first().map(|s| format!("//trace {}", s.id)), "status": if failed > 0 { "bad" } else { "" } }))
        })
        .collect();
    groups.sort_by_key(|(total, _)| std::cmp::Reverse(*total));
    let most = groups.first().map(|(total, _)| *total).unwrap_or(0);
    groups
        .into_iter()
        .map(|(total, mut row)| {
            row["part"] = json!(part(total, most));
            row
        })
        .collect()
}

/// A step as a row of a list: what it was, how long it took, and the trace opened at it.
fn step_item(s: &crate::store::SpanRow, now: i64) -> Value {
    let model = s.kind == "model_call";
    let what = match (model, s.what.is_empty()) {
        (true, _) => format!("The model, {}", s.what),
        (false, true) => s.kind.replace('_', " "),
        (false, false) => s.what.clone(),
    };
    // A request to the model is told by what was sent and how soon it began to answer.
    let mut asked = format!("{} in, {} out", fmt_tokens(s.num("input_tokens")), fmt_tokens(s.num("output_tokens")));
    if s.num("ttft_ms") > 0 {
        asked.push_str(&format!(", first word after {}", fmt_ms(s.num("ttft_ms"))));
    }
    let said = [s.text("error"), s.text("summary"), if model { asked } else { String::new() }].into_iter().find(|t| !t.trim().is_empty()).unwrap_or_default();
    json!({
        "title": what,
        "badge": fmt_ms(span_took(s, now)),
        "sub": first_line(&crate::secrets::kept(&said), 160),
        "bad": !s.ok && s.dur_ms.is_some(),
        "run": format!("//trace {}", s.id),
    })
}

/// Where the time and the tokens of the session went.
async fn stats(desk: &Desk) -> Result<Value> {
    let Some(session) = desk.talk.lock().await.session.clone() else { return Ok(flash("no session open yet")) };
    let spans = desk.store.spans_for_root(&session.root_id)?;
    let title = "Time and tokens in this session";
    if spans.is_empty() {
        return Ok(sheet("stats", title, vec![text("", "Nothing is recorded for this session yet. Steps are recorded from the first message on.", false)]));
    }
    let now = crate::telemetry::now_ms();
    let of = |kind: &str| spans.iter().filter(|s| s.kind == kind).collect::<Vec<_>>();
    let (models, tools) = (of("model_call"), of("tool_call"));
    let sum = |key: &str| models.iter().map(|s| s.num(key)).sum::<i64>();
    let clock: i64 = spans.iter().filter(|s| s.kind == "session_run" && s.session == session.root_id).map(|s| span_took(s, now)).sum();
    let spent = crate::tui::trace::spent(&spans, now);
    let time_in = |name: &str| spent.iter().find(|(n, _)| *n == name).map(|(_, ms)| *ms).unwrap_or(0);
    let work: i64 = spent.iter().map(|(_, ms)| *ms).sum();
    let failed: Vec<&crate::store::SpanRow> = spans.iter().filter(|s| !s.ok && s.dur_ms.is_some()).collect();
    let running: Vec<&crate::store::SpanRow> = spans.iter().filter(|s| s.dur_ms.is_none() && matches!(s.kind.as_str(), "model_call" | "tool_call" | "approval_wait" | "retry_wait")).collect();
    let mut agents: Vec<&str> = spans.iter().filter(|s| s.session != session.root_id && !s.session.is_empty()).map(|s| s.session.as_str()).collect();
    agents.sort_unstable();
    agents.dedup();

    let mut blocks = vec![figures_of(vec![
        figure("On the clock", fmt_ms(clock), format!("{} step{}", models.len(), if models.len() == 1 { "" } else { "s" }), ""),
        figure("The model", fmt_ms(time_in("the model")), format!("{} of the time, {} calls", pct(time_in("the model"), work), models.len()), ""),
        figure("Tools", fmt_ms(time_in("tools")), format!("{} of the time, {} calls", pct(time_in("tools"), work), tools.len()), ""),
        figure("Tokens", format!("{} in", fmt_tokens(sum("input_tokens"))), format!("{} out, {} read from cache", fmt_tokens(sum("output_tokens")), pct(sum("cache_read"), sum("input_tokens"))), ""),
        figure(
            "Failed",
            failed.len().to_string(),
            if failed.is_empty() { "nothing went wrong".into() } else { "listed below".into() },
            if failed.is_empty() { "good" } else { "bad" },
        ),
    ])];
    let mut shared = "The time of every call, added up.".to_string();
    if work > clock + clock / 20 && !agents.is_empty() {
        shared = format!("{} of work in {} on the clock: {} subagent{} worked at once.", fmt_ms(work), fmt_ms(clock), agents.len(), if agents.len() == 1 { "" } else { "s" });
    }
    blocks.push(meter("Where the time went", shared, spent.iter().map(|(name, ms)| (format!("{}{}", name[..1].to_uppercase(), &name[1..]), fmt_ms(*ms), *ms)).collect()));
    if !running.is_empty() {
        blocks.push(list("Going on now", running.iter().map(|s| step_item(s, now)).collect()));
    }
    if !failed.is_empty() {
        blocks.push(list(&format!("What failed · {}", failed.len()), failed.iter().take(12).map(|s| step_item(s, now)).collect()));
    }
    let mut slow: Vec<&crate::store::SpanRow> = spans.iter().filter(|s| matches!(s.kind.as_str(), "model_call" | "tool_call") && s.what != "spawn_agents").collect();
    slow.sort_by_key(|s| std::cmp::Reverse(span_took(s, now)));
    if !slow.is_empty() {
        blocks.push(list("The slowest steps", slow.iter().take(5).map(|s| step_item(s, now)).collect()));
        blocks.push(caption("A click on a step opens the trace at it."));
    }
    let by_tool = calls_by_name(&spans, "tool_call", now);
    if !by_tool.is_empty() {
        blocks.push(table("By tool", &["", "Calls", "Failed", "Typical", "95 in 100", "In all"], vec![]).tap_rows(by_tool));
    }
    let by_model = calls_by_name(&spans, "model_call", now);
    if !by_model.is_empty() {
        blocks.push(table("By model", &["", "Calls", "Failed", "Typical", "95 in 100", "In all", "In / out"], vec![]).tap_rows(by_model));
    }
    if !agents.is_empty() {
        let mut rows: Vec<(i64, Value)> = std::iter::once(session.root_id.as_str())
            .chain(agents.iter().copied())
            .map(|id| {
                let mine: Vec<&crate::store::SpanRow> = spans.iter().filter(|s| s.session == id).collect();
                let count = |kind: &str| mine.iter().filter(|s| s.kind == kind).count();
                let tokens = |key: &str| mine.iter().filter(|s| s.kind == "model_call").map(|s| s.num(key)).sum::<i64>();
                let time: i64 = mine.iter().filter(|s| s.kind == "session_run").map(|s| span_took(s, now)).sum();
                let name = mine.iter().map(|s| s.agent.as_str()).find(|a| !a.is_empty()).map(|a| format!("subagent {a}")).unwrap_or_else(|| "This session".into());
                let cells = vec![name, count("model_call").to_string(), count("tool_call").to_string(), fmt_ms(time), format!("{} / {}", fmt_tokens(tokens("input_tokens")), fmt_tokens(tokens("output_tokens")))];
                (time, json!({ "cells": cells }))
            })
            .collect();
        let most = rows.iter().map(|(time, _)| *time).max().unwrap_or(0);
        for (time, row) in &mut rows {
            row["part"] = json!(part(*time, most));
        }
        let count = rows.len();
        let whose = table("", &["", "Model calls", "Tool calls", "Running", "In / out"], vec![]).tap_rows(rows.into_iter().map(|(_, row)| row).collect());
        blocks.push(fold(&format!("By session · {count}"), count <= 6, vec![whose]));
    }
    let mut made = sheet("stats", title, blocks);
    made["sheet"]["again"] = json!("/stats");
    Ok(made)
}

/// What the session did, a step a row, with the whole of the step chosen
/// beside them: the TUI's /trace, to be walked with the pointer as well.
/// `at` is a span to open it on.
async fn trace(desk: &Desk, at: &str) -> Result<Value> {
    use crate::tui::trace::{Kind, State};
    let talk = desk.talk.lock().await;
    let Some(session) = talk.session.clone() else { return Ok(flash("no session open yet")) };
    let spans = desk.store.spans_for_root(&session.root_id)?;
    if spans.is_empty() {
        return Ok(sheet("trace", "What this session did", vec![text("", "Nothing is recorded for this session yet.", false)]));
    }
    let now = crate::telemetry::now_ms();
    let notes = crate::telemetry::Notes::load(&desk.store, &spans);
    let none = std::collections::HashSet::new();
    let rows = crate::tui::trace::rows(&spans, &notes, &none, false, now);
    let failed: std::collections::HashSet<i64> = crate::tui::trace::rows(&spans, &notes, &none, true, now).iter().map(|r| r.id).collect();
    let wanted = at.trim().parse::<i64>().ok();
    // A tool call is a row of its own only when it is not the first of its step.
    let chosen = wanted.and_then(|id| rows.iter().find(|r| r.id == id || r.tool == Some(id))).map(|r| r.id);
    let shown: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.id,
                "depth": r.depth,
                "kind": match r.kind { Kind::Run => "run", Kind::Agent => "agent", Kind::Step => "step", Kind::Tool => "tool", Kind::Wait => "wait", Kind::Other => "other" },
                "state": match r.state { State::Done => "done", State::Failed => "failed", State::Running => "running" },
                "number": r.number,
                "title": crate::secrets::kept(&r.title),
                "model": r.model_ms.map(fmt_ms),
                "tool": r.tool_ms.map(fmt_ms),
                "foldable": r.foldable,
                "failed": failed.contains(&r.id),
                // Where in the conversation the model's reply for this step is, when it is on the page.
                "at": if r.message > 0 && r.session == session.id { talk.row_of(r.message) } else { None },
            })
        })
        .collect();
    let spent = crate::tui::trace::spent(&spans, now);
    let block = json!({
        "type": "trace",
        "rows": shown,
        "chosen": chosen,
        "failed": failed.len(),
        "running": rows.iter().any(|r| r.state == State::Running),
    });
    let mut made = sheet(
        "trace",
        "What this session did",
        vec![meter("", "", spent.iter().map(|(name, ms)| (format!("{}{}", name[..1].to_uppercase(), &name[1..]), fmt_ms(*ms), *ms)).collect()), block],
    );
    made["sheet"]["hint"] = json!(crate::tui::trace::headline(&spans, now));
    made["sheet"]["again"] = json!("/trace");
    made["sheet"]["wide"] = json!(true);
    Ok(made)
}

/// Everything about one step of the trace, for the pane beside the steps.
async fn trace_step(desk: &Desk, arg: &str) -> Result<Value> {
    use crate::tui::trace::Tone;
    let asked: Value = serde_json::from_str(arg)?;
    let (id, width) = (asked["id"].as_i64().unwrap_or(0), asked["width"].as_u64().unwrap_or(90).clamp(40, 200) as usize);
    let Some(session) = desk.talk.lock().await.session.clone() else { return Ok(flash("no session open yet")) };
    let spans = desk.store.spans_for_root(&session.root_id)?;
    let now = crate::telemetry::now_ms();
    let notes = crate::telemetry::Notes::load(&desk.store, &spans);
    let rows = crate::tui::trace::rows(&spans, &notes, &std::collections::HashSet::new(), false, now);
    let Some(row) = rows.iter().find(|r| r.id == id) else { return Ok(json!({ "step": { "id": id, "lines": [["dim", "It is no longer in the record: read the trace again."]] } })) };
    let lines: Vec<Value> = crate::tui::trace::detail(row, &spans, &desk.store, now, width)
        .into_iter()
        .map(|(tone, line)| json!([match tone { Tone::Head => "head", Tone::Label => "label", Tone::Text => "text", Tone::Dim => "dim", Tone::Bad => "bad" }, line]))
        .collect();
    Ok(json!({ "step": { "id": id, "lines": lines } }))
}

fn sessions(desk: &Desk) -> Result<Value> {
    let items: Vec<Value> = desk
        .store
        .list_sessions(false, 200)?
        .iter()
        .map(|s| {
            let row = session_row(s);
            json!({
                "title": row["title"],
                "sub": row["place"],
                "badge": row["age"],
                "run": format!("//open {}", s.id),
                "actions": [{ "label": "Delete", "run": format!("//delete {}", s.id), "danger": true }],
            })
        })
        .collect();
    if items.is_empty() {
        return Ok(sheet("sessions", "Sessions", vec![caption("There are no sessions yet.")]));
    }
    // Clearing them all out is one button, asked about before it is done.
    let all = json!({ "type": "acts", "title": "", "items": [{ "label": "Delete all…", "run": "//deleteall", "danger": true }] });
    Ok(sheet("sessions", "Sessions", vec![all, list("", items)]))
}

/// /phone: the narsil app on a phone. Whatever was asked, the sheet says how things stand
/// after it, with buttons for what can be done next; asked to pair, it shows the code to scan.
async fn phone(desk: &Desk, app: &AppHandle, arg: &str) -> Result<Value> {
    // Forgetting a phone cannot be taken back short of pairing it again: asked about first.
    if let Some(who) = arg.strip_prefix("forget ") {
        let (who, yes) = agreed(who);
        if !yes {
            return Ok(json!({ "ask": { "title": format!("Forget {who}?"), "text": "It is cut off at once, and cannot connect again until it is paired again.", "yes": "Forget it", "run": format!("/phone forget {who} yes") } }));
        }
        let answer = crate::phone::asked(&*desk.conn(app).await?, &format!("forget {who}")).await?;
        return Ok(phone_shown(&answer));
    }
    Ok(phone_shown(&crate::phone::asked(&*desk.conn(app).await?, arg).await?))
}

fn phone_shown(answer: &crate::phone::Answer) -> Value {
    let on = answer.status["on"] == true;
    let mut blocks = Vec::new();
    if let Some(link) = &answer.link {
        match crate::phone::qr_svg(link) {
            // (The code is black and white and nothing else: the two characters a URL would take amiss.)
            Ok(svg) => blocks.push(json!({ "type": "image", "url": format!("data:image/svg+xml,{}", svg.replace('%', "%25").replace('#', "%23")) })),
            Err(e) => blocks.push(caption(format!("{e:#}"))),
        }
    }
    if !answer.said.is_empty() {
        blocks.push(text("", answer.said.clone(), false));
    }
    for (what, command) in &answer.commands {
        blocks.push(command_block(what, command));
    }
    if let Some(link) = &answer.link {
        blocks.push(text("Or paste this in the app", link.clone(), true));
    }
    blocks.push(text("", crate::phone::standing(&answer.status), false));
    let mut acts = Vec::new();
    if on {
        acts.push(json!({ "label": if answer.link.is_some() { "Another code" } else { "Pair a phone" }, "run": "/phone pair" }));
        acts.push(json!({ "label": "Turn off", "run": "/phone off" }));
    } else {
        acts.push(json!({ "label": "Let phones connect", "run": "/phone on" }));
    }
    blocks.push(json!({ "type": "acts", "title": "", "items": acts }));
    let phones = crate::phone::paired(&answer.status);
    if phones.is_empty() {
        blocks.push(caption("No phones are paired."));
    } else {
        let items = phones
            .iter()
            .map(|(id, name, seen)| json!({ "title": name, "sub": format!("{seen} · {id}"), "actions": [{ "label": "Forget", "run": format!("/phone forget {id}") }] }))
            .collect();
        blocks.push(list("Paired", items));
    }
    sheet("phone", "Phone", blocks)
}

/// What a command was asked to do, and whether it was said to be meant: the
/// window asks first about what cannot be taken back, and says `yes` after.
fn agreed(arg: &str) -> (&str, bool) {
    match arg.trim().rsplit_once(' ') {
        Some((rest, "yes")) => (rest.trim(), true),
        _ => (arg.trim(), false),
    }
}

/// A session with its subagents, and theirs: what goes when it is deleted.
fn family_of(desk: &Desk, id: &str) -> Result<Vec<String>> {
    let mut family = vec![id.to_string()];
    let mut at = 0;
    while at < family.len() {
        family.extend(desk.store.children(&family[at])?.into_iter().map(|c| c.id));
        at += 1;
    }
    Ok(family)
}

/// Delete every session that is not at work. Asked for, it is asked about, saying how
/// many go and what is left; said to be meant (`yes`, and which sessions were meant),
/// it is done to those and no others: a session begun or finished while the question
/// stood is not one that was agreed to.
async fn delete_all(app: &AppHandle, desk: &Desk, arg: &str) -> Result<Value> {
    let mut said = arg.split_whitespace();
    let meant: Option<Vec<&str>> = (said.next() == Some("yes")).then(|| said.collect()).filter(|ids: &Vec<&str>| !ids.is_empty());
    let sure = meant.is_some();
    let sessions = desk.store.list_sessions(false, 100_000)?;
    if sessions.is_empty() {
        return Ok(flash("there are no sessions to delete"));
    }
    let conn = desk.conn(app).await?;
    let status = conn.call(Command::Status).await?;
    let at_work = |id: &String| status["running"].as_array().is_some_and(|running| running.iter().any(|r| r.as_str() == Some(id.as_str())));
    let (mut going, mut left) = (Vec::new(), 0);
    for session in sessions {
        let family = family_of(desk, &session.id)?;
        if session.run_state == "running" || family.iter().any(at_work) {
            left += 1;
        } else if meant.as_ref().is_none_or(|meant| meant.contains(&session.id.as_str())) {
            going.push((session, family));
        }
    }
    if going.is_empty() && sure {
        return Ok(json!({ "flash": "none of those sessions is there to delete any more", "sessions": true }));
    }
    if going.is_empty() {
        bail!("every session is at work: stop them first, then delete them");
    }
    // The goals still to be worked on would only begin again in new sessions.
    let mut goals = Vec::new();
    for (session, _) in &going {
        let goal = session.goal_id.as_ref().and_then(|goal| desk.store.goal_get(goal).ok().flatten());
        goals.extend(goal.filter(|goal| !matches!(goal.status.as_str(), "completed" | "cancelled")).map(|goal| goal.id));
    }
    let plural = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    if !sure {
        let mut text = "Every conversation, with its subagents and the trace of what was done, is deleted for good. The files they changed stay as they are.".to_string();
        if left > 0 {
            text.push_str(&format!("\n\n{} at work {} left: stop {} to delete {} too.", plural(left, "session", "sessions"), if left == 1 { "is" } else { "are" }, if left == 1 { "it" } else { "them" }, if left == 1 { "it" } else { "them" }));
        }
        if !goals.is_empty() {
            text.push_str(&format!("\n\n{} still being worked on {} cancelled.", plural(goals.len(), "goal", "goals"), if goals.len() == 1 { "is" } else { "are" }));
        }
        let all = if left == 0 { "all " } else { "" };
        return Ok(json!({ "ask": {
            "title": format!("Delete {all}{}?", plural(going.len(), "session", "sessions")),
            "text": text,
            "yes": format!("Delete {}", going.len()),
            "no": "Keep them",
            "danger": true,
            "run": format!("//deleteall yes {}", going.iter().map(|(session, _)| session.id.as_str()).collect::<Vec<_>>().join(" ")),
        } }));
    }
    for goal in goals {
        conn.call(Command::GoalAction { id: goal, action: "cancel".into() }).await?;
    }
    let mut gone = Vec::new();
    for (session, family) in &going {
        desk.store.delete_session(&session.id)?;
        gone.extend(family.iter().cloned());
    }
    let mut told = format!("deleted {}", plural(going.len(), "session", "sessions"));
    if left > 0 {
        told.push_str(&format!("; {} at work {} left", plural(left, "session", "sessions"), if left == 1 { "was" } else { "were" }));
    }
    let mut done = json!({ "flash": told, "sessions": true, "gone": gone });
    let mut talk = desk.talk.lock().await;
    if talk.session.as_ref().is_some_and(|shown| done["gone"].as_array().is_some_and(|gone| gone.iter().any(|id| id.as_str() == Some(shown.id.as_str())))) {
        *talk = Talk::default();
        super::retitle(app, None);
        done["talk"] = talk.patch(true);
    }
    Ok(done)
}

/// Delete a session, with its subagents and all that is theirs. Asked for, it is
/// asked about; said to be meant (`<id> yes`), it is done.
async fn delete(app: &AppHandle, desk: &Desk, arg: &str) -> Result<Value> {
    let (id, sure) = agreed(arg);
    if id.is_empty() {
        bail!("which session?");
    }
    let id = desk.store.resolve_session(id)?;
    let session = desk.store.get_session(&id)?.ok_or_else(|| anyhow!("that session is no longer there"))?;
    let title = if session.title.trim().is_empty() { "New session".to_string() } else { first_line(&session.title, 60) };
    let family = family_of(desk, &id)?;
    let conn = desk.conn(app).await?;
    let status = conn.call(Command::Status).await?;
    let at_work = |id: &String| status["running"].as_array().is_some_and(|running| running.iter().any(|r| r.as_str() == Some(id.as_str())));
    if session.run_state == "running" || family.iter().any(at_work) {
        bail!("“{title}” is at work: stop it first, then delete it");
    }
    // A goal that is still to be worked on would only begin again in a new session.
    let goal = match &session.goal_id {
        Some(goal) => desk.store.goal_get(goal)?.filter(|g| !matches!(g.status.as_str(), "completed" | "cancelled")),
        None => None,
    };
    if !sure {
        let messages = desk.store.message_count(&id)?;
        let mut text = format!("{messages} message{} and the trace of what was done", if messages == 1 { "" } else { "s" });
        match family.len() - 1 {
            0 => text.push(' '),
            1 => text.push_str(", with its subagent's, "),
            n => text.push_str(&format!(", with those of its {n} subagents, ")),
        }
        text.push_str("are deleted for good. The files it changed stay as they are.");
        if goal.is_some() {
            text.push_str("\n\nThe goal it was working on is cancelled.");
        }
        return Ok(json!({ "ask": { "title": format!("Delete “{title}”?"), "text": text, "yes": "Delete", "no": "Keep it", "danger": true, "run": format!("//delete {id} yes") } }));
    }
    if let Some(goal) = goal {
        conn.call(Command::GoalAction { id: goal.id, action: "cancel".into() }).await?;
    }
    desk.store.delete_session(&id)?;
    // (Its subagents go with it, and so do the tabs they were in.)
    let mut done = json!({ "flash": format!("deleted “{title}”"), "sessions": true, "gone": family });
    // The conversation in the window, if it was that one or one of its subagents', is no more.
    let mut talk = desk.talk.lock().await;
    if talk.session.as_ref().is_some_and(|shown| family.contains(&shown.id)) {
        *talk = Talk::default();
        super::retitle(app, None);
        done["talk"] = talk.patch(true);
    }
    Ok(done)
}

fn goals(desk: &Desk) -> Result<Value> {
    let found = desk.store.goal_list(true)?;
    if found.is_empty() {
        return Ok(json!({ "flash": "no goals yet: say what to achieve", "insert": "/goal " }));
    }
    let items = found
        .iter()
        .map(|g| {
            let mut actions = Vec::new();
            match g.status.as_str() {
                "active" => actions.push(json!({ "label": "Pause", "run": format!("//goal pause {}", g.id) })),
                "paused" | "blocked" | "limited" => actions.push(json!({ "label": "Resume", "run": format!("//goal resume {}", g.id) })),
                _ => {}
            }
            if !matches!(g.status.as_str(), "completed" | "cancelled") {
                actions.push(json!({ "label": "Cancel", "run": format!("//goal cancel {}", g.id), "danger": true }));
            }
            let mut sub = format!("{} turns · {}", g.iterations, fmt_age(g.updated_at));
            if !g.note.trim().is_empty() {
                sub.push_str(&format!("\n{}", first_line(&g.note, 200)));
            }
            json!({
                "title": first_line(&g.objective, 120),
                "sub": sub,
                "badge": g.status,
                "on": g.status == "active",
                "run": g.session_id.as_ref().map(|id| format!("//open {id}")),
                "actions": actions,
            })
        })
        .collect();
    Ok(sheet("goals", "Goals", vec![list("", items)]))
}

async fn memory(desk: &Desk, query: &str) -> Result<Value> {
    let cfg = Config::load(&desk.paths)?;
    let scopes = match &desk.talk.lock().await.session {
        Some(s) => crate::context::scopes_for(s),
        None => vec!["global".to_string(), crate::context::project_scope(&desk.open.cwd)],
    };
    let state = crate::memory::refresh(&desk.store, &cfg, &desk.paths);
    let found = if query.is_empty() { desk.store.memory_list(&scopes, 200) } else { desk.store.memory_search(query, &scopes, 30) }?;
    let root = crate::memory::root(&cfg, &desk.paths);
    let mut about = vec![format!("Notes in {} (edit them with any editor).", root.dir.display())];
    if !state.available {
        about.push(format!("Not reachable right now: showing the index's copy. {}", state.why));
    }
    about.extend(state.problems.iter().map(|p| format!("! {p}")));
    let mut blocks = vec![text("", about.join("\n"), false)];
    if found.is_empty() {
        blocks.push(text("", "Nothing here yet. /remember <text> saves a global memory; the agent saves its own as it learns.", false));
    } else {
        let items = found
            .iter()
            .map(|m| {
                json!({
                    "title": m.title,
                    "sub": m.body.trim(),
                    "badge": format!("{} · {}", m.scope.split(':').next().unwrap_or(""), m.kind),
                    "actions": [{ "label": "Forget", "run": format!("/forget {}", m.id), "danger": true }],
                })
            })
            .collect();
        blocks.push(list("", items));
    }
    let mut made = sheet("memory", "Memory", blocks);
    made["sheet"]["filter"] = json!("");
    Ok(made)
}

async fn mcp(desk: &Desk, app: &AppHandle, did: Option<(&str, &str)>) -> Result<Value> {
    let conn = desk.conn(app).await?;
    let servers = match did {
        Some((action, name)) => conn.call(Command::McpAction { name: name.to_string(), action: action.to_string() }).await?,
        None => conn.call(Command::McpServers).await?,
    };
    let servers = servers.as_array().cloned().unwrap_or_default();
    if servers.is_empty() {
        return Ok(sheet("mcp", "MCP servers", vec![text("", "No MCP servers yet. `narsil mcp add` adds one, and so does a pack.", false)]));
    }
    let items = servers
        .iter()
        .map(|s| {
            let name = s["name"].as_str().unwrap_or("");
            let enabled = s["enabled"] == true;
            // The state is said as the daemon says it: a word, or a word with its reason.
            let state = match &s["state"] {
                Value::String(word) => word.clone(),
                Value::Object(o) => o.iter().map(|(k, v)| format!("{k}: {}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect::<Vec<_>>().join(", "),
                other => other.to_string(),
            };
            let mut actions = vec![
                json!({ "label": if enabled { "Disable" } else { "Enable" }, "run": format!("//mcp {} {name}", if enabled { "disable" } else { "enable" }) }),
                json!({ "label": "Refresh", "run": format!("//mcp refresh {name}") }),
            ];
            if s["oauth"] == true {
                let signed_in = s["signed_in"].is_string();
                actions.push(json!({ "label": if signed_in { "Sign out" } else { "Sign in" }, "run": format!("//mcp {} {name}", if signed_in { "logout" } else { "login" }) }));
            }
            json!({
                "title": name,
                "sub": format!("{}\n{state}", s["target"].as_str().unwrap_or("")),
                "badge": format!("{} tools", s["tools"].as_u64().unwrap_or(0)),
                "on": enabled,
                "actions": actions,
            })
        })
        .collect();
    Ok(sheet("mcp", "MCP servers", vec![list("", items)]))
}

async fn agents(desk: &Desk, app: &AppHandle) -> Result<Value> {
    let Some(session) = desk.talk.lock().await.session.clone() else { return Ok(flash("no session open yet")) };
    let got = desk.conn(app).await?.call(Command::SessionGet { id: session.id.clone() }).await?;
    let agents: Vec<crate::store::AgentInfo> = serde_json::from_value(got["agents"].clone()).unwrap_or_default();
    if agents.is_empty() {
        return Ok(flash("no subagents in this session; the agent spawns them for independent pieces of work"));
    }
    let items = agents
        .iter()
        .map(|a| {
            json!({
                "title": a.name,
                "sub": if a.activity.is_empty() { first_line(&a.task, 200) } else { format!("{}\n{}", first_line(&a.task, 200), a.activity) },
                "badge": a.state,
                "on": a.state == "running",
                "bad": a.state == "failed",
                "run": format!("//open {}", a.id),
            })
        })
        .collect();
    Ok(sheet("agents", "Subagents", vec![list("", items)]))
}

async fn doctor(desk: &Desk) -> Result<Value> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let looking = tokio::spawn(crate::doctor::run(desk.paths.clone(), tx));
    let mut checks = Vec::new();
    while let Some(check) = rx.recv().await {
        checks.push(check);
    }
    let _ = looking.await;
    let items = checks
        .iter()
        .map(|c| {
            let level = format!("{:?}", c.level).to_lowercase();
            let mut sub = c.text.clone();
            for more in &c.more {
                sub.push('\n');
                sub.push_str(more);
            }
            json!({ "title": c.name, "sub": sub, "badge": level, "on": level == "good", "bad": !matches!(level.as_str(), "good" | "note") })
        })
        .collect();
    Ok(sheet("doctor", "How narsil is set up", vec![text("", crate::doctor::verdict(&checks), false), list("", items)]))
}

fn help() -> Value {
    let items = complete::commands()
        .iter()
        .map(|c| {
            let here = !NOT_YET.contains(&c.name);
            json!({
                "title": format!("{} {}", c.name, c.args).trim_end(),
                "sub": c.does,
                "badge": if here { "" } else { "TUI only, for now" },
                "insert": if here { Some(format!("{} ", c.name)) } else { None },
            })
        })
        .collect();
    let mut made = sheet("help", "Commands", vec![list("", items)]);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["hint"] = json!("Type a command where you type a message. Enter sends; shift+Enter starts a new line; Esc stops the agent.");
    made
}

// ---- the commands ------------------------------------------------------------------

/// The session in the window as it now stands in the database, sent to the window
/// with whatever else changed.
async fn refreshed(desk: &Desk, talk: &mut Talk) -> Value {
    let id = talk.session.as_ref().map(|s| s.id.clone());
    if let Some(now) = id.and_then(|id| desk.store.get_session(&id).ok().flatten()) {
        talk.session = Some(now);
    }
    talk.patch(false)
}

/// The themes, the one in force marked. Pointing at one shows it; a click keeps it.
fn themes(desk: &Desk) -> Value {
    let kept = native::theme_kept(&desk.paths);
    let items = native::themes()
        .into_iter()
        .map(|t| {
            let name = t["name"].as_str().unwrap_or("").to_string();
            json!({ "title": name, "sub": t["about"], "colors": t["colors"], "on": name == kept, "theme": name, "run": format!("/theme {name}") })
        })
        .collect();
    let mut made = sheet("themes", "Themes", vec![swatches("", items)]);
    made["sheet"]["hint"] = json!("Point at a theme to try it on; click to keep it. The TUI wears the same one.");
    made
}

/// The daemon's log: this session's lines if one is open, and only the warnings or the errors if asked.
async fn logs(desk: &Desk, arg: &str) -> Result<Value> {
    let (levels, what): (&[&str], &str) = match arg.trim() {
        "errors" | "error" | "e" => (&["ERROR"], "errors"),
        "warnings" | "warn" | "w" => (&["ERROR", " WARN"], "warnings and errors"),
        _ => (&[], "everything"),
    };
    let session = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone());
    let whole = std::fs::read_to_string(desk.paths.log_file()).unwrap_or_default();
    let mark = session.as_ref().map(|id| format!("[{id}"));
    let lines: Vec<&str> = whole
        .lines()
        .filter(|l| mark.as_ref().is_none_or(|m| l.contains(m.as_str())))
        .filter(|l| levels.is_empty() || levels.iter().any(|lv| l.contains(lv)))
        .collect();
    let shown = lines[lines.len().saturating_sub(400)..].join("\n");
    let title = match &session {
        Some(id) => format!("Log of session {id}: {what}"),
        None => format!("The daemon's log: {what}"),
    };
    let body = if shown.is_empty() { "Nothing has been logged.".to_string() } else { shown };
    let mut made = sheet("logs", &title, vec![text("", body, true)]);
    made["sheet"]["end"] = json!(true);
    made["sheet"]["hint"] = json!(format!("{} · /logs errors and /logs warnings narrow it", desk.paths.log_file().display()));
    Ok(made)
}

/// The configuration as it is on disk, and a way to the file.
/// Every setting of config.toml, each changed where it stands.
fn config(desk: &Desk) -> Result<Value> {
    let cfg = Config::load(&desk.paths)?;
    let file = desk.paths.config_file();
    let items = crate::tui::settings::listing(&cfg)
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name, "path": s.path, "help": s.help.join(" "), "kind": s.kind, "value": s.value,
                "default": s.default, "changed": s.default.as_ref().is_some_and(|d| *d != s.value), "at_start": s.at_start,
            })
        })
        .collect::<Vec<_>>();
    let ways = list("", vec![json!({ "title": "Open config.toml in your editor", "sub": file.display().to_string(), "run": "//open-config" })]);
    let mut made = sheet("config", "Settings", vec![json!({ "type": "settings", "items": items }), ways]);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["hint"] = json!("A change is kept in config.toml as it is made, and the daemon reads it at once. A dot marks what is not as narsil comes.");
    Ok(made)
}

/// Keep one setting: `{path, text}` makes it what was typed, `{path}` alone puts it back
/// to its default. The file is changed as it stands now, so what was changed elsewhere stays.
async fn config_keep(desk: &Desk, app: &AppHandle, arg: &str) -> Result<Value> {
    let asked: Value = serde_json::from_str(arg)?;
    let path: Vec<String> = serde_json::from_value(asked["path"].clone())?;
    let cfg = Config::load(&desk.paths)?;
    let cfg = crate::tui::settings::changed(&cfg, &path, asked["text"].as_str()).map_err(|why| anyhow!("not kept: {why}"))?;
    cfg.save(&desk.paths)?;
    crate::obsidian::set_wait(cfg.obsidian.timeout_secs);
    let kept = crate::tui::settings::listing(&cfg).into_iter().find(|s| s.path == path);
    let name = kept.as_ref().map(|s| s.name.clone()).unwrap_or_default();
    let mut out = json!({
        "setting": kept.map(|s| json!({ "value": s.value, "changed": s.default.as_ref().is_some_and(|d| *d != s.value) })),
        "flash": format!("{name} kept"),
    });
    if path == ["tui", "theme"] {
        out["theme"] = json!(native::theme_kept(&desk.paths));
    }
    if let Err(e) = desk.conn(app).await?.call(Command::Reload).await {
        out["flash"] = json!(format!("{name} is kept in config.toml, but the daemon has not read it (/reload asks again): {e:#}"));
    }
    Ok(out)
}

/// The keys the window answers to.
fn keys() -> Value {
    let cmd = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
    let key = |keys: String, does: &str| json!({ "title": does, "badge": keys });
    let items = vec![
        key("Enter".into(), "Send what is typed"),
        key("Shift+Enter".into(), "A new line in the message"),
        key("Esc".into(), "Stop the run, or close what is open"),
        key(format!("{cmd}K  or  /"), "The super bar: every command, session and theme"),
        key(format!("{cmd}N"), "A new session"),
        key(format!("{cmd}T  {cmd}W"), "A new tab, and close the tab in front (its session stays)"),
        key(format!("Ctrl+Tab  {cmd}1…9"), "From tab to tab; Ctrl+click a session to open it in a tab of its own"),
        key("Alt+←".into(), "In a sheet opened from another: back to that one"),
        key(format!("{cmd}."), "Show or hide the side panel: goal, work and subagents"),
        key(format!("{cmd}B"), "Slide the sessions away, or back; while they are away the open ones are tabs"),
        key(format!("{cmd}F"), "Search the sessions: by name as you type, then by what was said in them"),
        key("Delete".into(), "On a session in the sidebar: delete it, once you have said you mean it (or right-click it)"),
        key(format!("{cmd}O"), "The vault's notes, under the sessions: type to find one, Enter opens it"),
        key("↑ ↓  ← →  Enter".into(), "In /trace: from step to step, fold and unfold a run, and show the step in the conversation"),
        key("!".into(), "At the start of a message: run it as a shell command, where the session is"),
        key(format!("{cmd}V"), "Paste: a long paste or terminal output becomes a chip, an image too"),
        key(format!("{cmd}Shift+C"), "Copy the last reply as it was written"),
        key(format!("{cmd}+  {cmd}-  {cmd}0"), "Larger, smaller, as designed"),
        key("↑ ↓  ← →".into(), "In the super bar: through the commands, and from section to section"),
        key("Tab".into(), "In the super bar: take the command and go on typing"),
    ];
    sheet("keys", "Keys", vec![list("", items)])
}

/// How long a goal may go on, as the TUI offers it.
const BUDGETS: [(&str, &str); 7] = [
    ("30 minutes", "limit 30m"),
    ("1 hour", "limit 1h"),
    ("3 hours", "limit 3h"),
    ("3 more turns", "limit 3t"),
    ("10 more turns", "limit 10t"),
    ("until I stop it", "limit none"),
    ("pause it now", "pause"),
];

/// The goal this session is working on, while it is one that can still be worked on.
async fn goal_here(desk: &Desk) -> Result<Option<crate::store::Goal>> {
    let Some(id) = desk.talk.lock().await.session.as_ref().and_then(|s| s.goal_id.clone()) else { return Ok(None) };
    Ok(desk.store.goal_get(&id)?.filter(|g| !matches!(g.status.as_str(), "completed" | "cancelled")))
}

/// The sections of the super bar, as the TUI's has them: what each holds, by name.
pub(super) fn sections() -> Vec<Value> {
    quick::sections().iter().map(|s| json!({ "name": s.name, "commands": s.commands })).collect()
}

/// What the super bar says beside its commands just now (`state`), which of them do
/// not apply and why (`off`); or, asked for a command's `choices`, what it can be given.
pub(super) async fn bar(desk: &Desk, app: &AppHandle, choices: Option<&str>) -> Result<Value> {
    let session = desk.talk.lock().await.session.clone();
    let running = desk.talk.lock().await.run_state == "running";
    if let Some(cmd) = choices {
        let in_use = match &session {
            Some(s) => s.model.clone(),
            None => desk.pending_model.lock().await.clone().unwrap_or_else(|| Config::load(&desk.paths).map(|c| c.model.default).unwrap_or_default()),
        };
        return Ok(match cmd {
            "/theme" => json!({ "items": native::themes().iter().map(|t| json!({ "name": t["name"], "about": t["about"] })).collect::<Vec<_>>(), "current": native::theme_kept(&desk.paths) }),
            "/logs" => json!({ "items": [{ "name": "errors", "about": "only what went wrong" }, { "name": "warnings", "about": "warnings and errors" }], "current": null }),
            "/provider" => {
                let cfg = Config::load(&desk.paths)?;
                json!({ "items": cfg.providers.keys().map(|p| json!({ "name": p, "about": "" })).collect::<Vec<_>>(), "current": in_use.split('/').next() })
            }
            "/model" => {
                let found = desk.conn(app).await?.call(Command::Models).await?;
                let providers: Vec<ProviderModels> = serde_json::from_value(found["providers"].clone())?;
                let items: Vec<Value> = providers.iter().flat_map(|p| p.models.iter().map(move |m| json!({ "name": format!("{}/{m}", p.name), "about": "" }))).collect();
                json!({ "items": items, "current": in_use })
            }
            _ => json!({ "items": [], "current": null }),
        });
    }
    let mut off: Vec<(&str, &str)> = Vec::new();
    let mut state: Vec<(&str, String)> = vec![("/theme", format!("now {}", native::theme_kept(&desk.paths)))];
    match &session {
        None => off.extend(["/continue", "/resend", "/compact", "/title", "/pause", "/trace", "/usage", "/stats", "/agents", "/budget", "/back"].map(|name| (name, "no session yet"))),
        Some(s) => {
            if running {
                off.push(("/continue", "already working"));
                off.push(("/resend", "already working"));
                off.push(("/compact", "it is working"));
                off.push(("/cleargoal", "it is working"));
            } else {
                off.push(("/pause", "nothing is running"));
            }
            if s.parent_id.is_none() {
                off.push(("/back", "not a subagent's session"));
            }
            if s.goal_id.is_none() {
                off.push(("/budget", "no goal at work here"));
            }
            state.push(("/model", format!("now {}", s.model)));
            state.push((if s.perm_mode == "auto" { "/auto" } else { "/ask" }, "on now".to_string()));
            state.push(("/cd", format!("now in {}", session_row(s)["place"].as_str().unwrap_or(""))));
            if !s.title.trim().is_empty() {
                state.push(("/title", format!("now {}", first_line(&s.title, 40))));
            }
        }
    }
    let pairs = |v: Vec<(&str, String)>| v.into_iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>();
    // A pack added from a terminal, say, since the window was last told what there is.
    let changed = desk.packs.take_up(&desk.paths).then(packs::commands);
    Ok(json!({ "offered": changed, "off": pairs(off.into_iter().map(|(k, v)| (k, v.to_string())).collect()), "state": pairs(state) }))
}

/// A directory of this machine: its folders, then its files. A folder opens; a file is shown.
async fn files(desk: &Desk, arg: &str) -> Result<Value> {
    let here = desk.here().await;
    if crate::remote::is_remote(&here) && arg.is_empty() {
        return Ok(flash("this session works on another machine: ask the agent to read its files, or ! ls"));
    }
    let dir = if arg.is_empty() { std::path::PathBuf::from(&here) } else { crate::util::expand_tilde(arg) };
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    let mut found: Vec<(bool, String)> = std::fs::read_dir(&dir)
        .map_err(|e| anyhow!("{} could not be read: {e}", dir.display()))?
        .flatten()
        .map(|e| (e.path().is_dir(), e.file_name().to_string_lossy().into_owned()))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let more = found.len().saturating_sub(800);
    let mut items = Vec::new();
    if let Some(up) = dir.parent() {
        items.push(json!({ "title": "..", "badge": "up", "run": format!("//files {}", up.display()) }));
    }
    for (is_dir, name) in found.into_iter().take(800) {
        let path = dir.join(&name);
        let shown = crate::attach::show(&path);
        items.push(if is_dir {
            json!({ "title": format!("{name}/"), "run": format!("//files {}", path.display()), "actions": [{ "label": "Name it in the message", "add": format!("{shown}/ ") }] })
        } else {
            json!({ "title": name, "run": format!("//file {}", path.display()), "actions": [{ "label": "Name it in the message", "add": format!("{shown} ") }] })
        });
    }
    if more > 0 {
        items.push(json!({ "title": format!("… and {more} more"), "sub": "narrow it with ! ls or ask the agent" }));
    }
    let mut made = sheet("files", &crate::attach::show(&dir), vec![list("", items)]);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["hint"] = json!("A folder opens, a file is shown. The buttons put a path in the message for the agent.");
    Ok(made)
}

/// The most of a file the window shows.
const FILE_SHOWN: u64 = 400 * 1024;

/// A file, as text or as the picture it is.
fn file(arg: &str) -> Result<Value> {
    let path = std::path::PathBuf::from(arg);
    let shown = crate::attach::show(&path);
    let about = std::fs::metadata(&path).map_err(|e| anyhow!("{shown} could not be read: {e}"))?;
    // A device or a pipe has no end to read to.
    if !about.is_file() {
        bail!("{shown} is not a file");
    }
    let size = about.len();
    let ways = list(
        "",
        vec![
            json!({ "title": "Name it in the message", "sub": shown, "add": format!("{shown} ") }),
            json!({ "title": "Open it in your editor", "run": format!("//open-file {}", path.display()) }),
            json!({ "title": "Back to its folder", "run": format!("//files {}", path.parent().map(|p| p.display().to_string()).unwrap_or_default()) }),
        ],
    );
    let body = if crate::attach::is_image(&path) && size <= crate::attach::MAX_IMAGE_BYTES {
        json!({ "type": "image", "url": native::thumb(arg)?["url"] })
    } else if size > FILE_SHOWN {
        text("", format!("{} is too large to show here ({} KB). Open it in your editor, or ask the agent about it.", shown, size / 1024), false)
    } else {
        // No more than is shown is read, whatever the file has grown to since it was measured.
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(&path).and_then(|file| file.take(FILE_SHOWN).read_to_end(&mut bytes)).map_err(|e| anyhow!("{shown} could not be read: {e}"))?;
        match String::from_utf8(bytes) {
            Ok(said) if !said.contains('\0') => text("", crate::secrets::kept(&said), true),
            _ => text("", "This is not a file of text.", false),
        }
    };
    let mut made = sheet("file", &shown, vec![ways, body]);
    made["sheet"]["hint"] = json!(format!("{} bytes", size));
    Ok(made)
}

/// A note's links to other notes, made into links the window can follow:
/// `[[House/Budget|the budget]]` reads "the budget" and opens House/Budget.
/// Code is left as it was written.
fn with_note_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if fenced || line.starts_with("    ") {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        while let Some((before, after)) = rest.split_once("[[") {
            let Some((inside, tail)) = after.split_once("]]").filter(|(inside, _)| !inside.is_empty() && !inside.contains(['[', '\n'])) else {
                out.push_str(before);
                out.push_str("[[");
                rest = after;
                continue;
            };
            out.push_str(before);
            let (target, words) = inside.split_once('|').unwrap_or((inside, inside));
            let named: String = target.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/') { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            out.push_str(&format!("[{}](narsil-note:{named})", words.replace(['[', ']'], "")));
            rest = tail;
        }
        out.push_str(rest);
    }
    out
}

/// A note of the vault, read as it is written: its markdown drawn, its links
/// to other notes followed with a click, and the notes that link to it listed.
/// `arg` is where it is on disk, or the name another note links to it by.
fn note(desk: &Desk, arg: &str, by_name: bool) -> Result<Value> {
    let cfg = Config::load(&desk.paths)?;
    let Some(vault) = crate::obsidian::Vault::open(&cfg) else { return Ok(flash("the vault is out of reach")) };
    let path = if by_name {
        let name = percent_decoded(arg);
        match vault.resolve(&name) {
            // It is named by its place in the vault.
            Ok(rel) => vault.root.join(rel),
            Err(_) => return Ok(flash(format!("there is no note called {name} in the vault yet"))),
        }
    } else {
        std::path::PathBuf::from(arg)
    };
    if !vault.holds(&path) || vault.closes(&path) {
        return Ok(flash("that is not a note narsil reads"));
    }
    let Some(said) = crate::obsidian::read_note(&path) else { return Ok(flash(format!("{} could not be read", crate::attach::show(&path)))) };
    let rel = path.strip_prefix(&vault.root).map(|rel| rel.to_path_buf()).unwrap_or_else(|_| path.clone());
    let shown = crate::obsidian::rel_string(&rel);
    // What stands between the rules at the head of a note is about the note, not of it.
    let (about, body) = match said.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---")) {
        Some((about, body)) => (about.trim().to_string(), body.trim_start_matches('\n')),
        None => (String::new(), said.as_str()),
    };
    let mut blocks = vec![json!({
        "type": "acts",
        "items": [
            { "label": "Name it in the message", "add": format!("{} ", crate::attach::show(&path)) },
            { "label": "Open in Obsidian", "run": format!("//obsidian {}", path.display()) },
            { "label": "Open in your editor", "run": format!("//open-file {}", path.display()) },
        ],
    })];
    if !about.is_empty() {
        blocks.push(fold("About this note", false, vec![text("", crate::secrets::kept(&about), true)]));
    }
    blocks.push(json!({ "type": "prose", "html": super::markdown(&with_note_links(&crate::secrets::kept(body))) }));
    let linked: Vec<Value> = vault.backlinks(&rel).into_iter().map(|from| json!({ "title": from, "run": format!("//notelink {from}") })).collect();
    if !linked.is_empty() {
        blocks.push(list(&format!("Linked from · {}", linked.len()), linked));
    }
    let title = rel.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or(shown.clone());
    let mut made = sheet(&format!("note {shown}"), &title, blocks);
    made["sheet"]["hint"] = json!(shown);
    made["sheet"]["deeper"] = json!(true);
    Ok(made)
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The machines a session can work on, and the way back to this one.
async fn ssh_hosts(desk: &Desk, app: &AppHandle) -> Result<Value> {
    let found = desk.conn(app).await?.call(Command::SshHosts).await?;
    let hosts: Vec<Value> = serde_json::from_value(found).unwrap_or_default();
    let here = desk.here().await;
    let on = crate::remote::split(&here).map(|(host, _)| host.to_string());
    let mut items = Vec::new();
    if on.is_some() {
        items.push(json!({ "title": "This machine", "sub": "bring the session back here", "run": "/ssh off" }));
    }
    for h in &hosts {
        let name = h["name"].as_str().unwrap_or("");
        let dir = h["dir"].as_str().unwrap_or("");
        items.push(json!({
            "title": name,
            "sub": if dir.is_empty() { h["target"].as_str().unwrap_or("").to_string() } else { format!("{} · starts in {dir}", h["target"].as_str().unwrap_or("")) },
            "badge": if h["configured"] == true { "config.toml" } else { "~/.ssh/config" },
            "on": on.as_deref() == Some(name),
            "run": format!("/ssh {name}"),
        }));
    }
    if hosts.is_empty() {
        items.push(json!({ "title": "No hosts yet", "sub": "narsil ssh add <name> <user@host>, or a Host in ~/.ssh/config" }));
    }
    let mut made = sheet("ssh", "Machines to work on", vec![list("", items)]);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["hint"] = json!("Click a machine to move this session to it. Nothing of narsil's is installed there.");
    Ok(made)
}

/// Put the session in another place: `host:/dir` as the daemon found it, or a directory
/// of this machine. With no session yet, the next one starts there.
async fn enter_place(desk: &Desk, app: &AppHandle, place: &str) -> Result<Option<Value>> {
    let open = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone());
    match open {
        Some(id) => {
            desk.conn(app).await?.call(Command::SetPlace { session: id.clone(), place: place.to_string() }).await?;
            Ok(Some(desk.show(app, &id).await?))
        }
        None => {
            *desk.place.lock().await = Some(place.to_string());
            Ok(None)
        }
    }
}

async fn ssh(desk: &Desk, app: &AppHandle, arg: &str) -> Result<Value> {
    let here = desk.here().await;
    let running = desk.talk.lock().await.run_state == "running";
    match arg.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => ssh_hosts(desk, app).await,
        ["off" | "local" | "home"] if !crate::remote::is_remote(&here) => Ok(flash("this session already works on this machine")),
        [_, ..] if running => Ok(flash("it is working: move it to another machine between turns")),
        ["off" | "local" | "home"] => {
            let home = desk.open.cwd.clone();
            let talk = enter_place(desk, app, &home).await?;
            Ok(json!({ "talk": talk, "flash": format!("back on this machine, in {home}"), "close": true, "sessions": true }))
        }
        [host, rest @ ..] if rest.len() <= 1 => {
            let dir = rest.first().copied().unwrap_or("");
            let cmd = Command::SshOpen { host: host.to_string(), dir: dir.to_string(), auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default() };
            let found = desk.conn(app).await?.call(cmd).await?;
            let place = found["place"].as_str().unwrap_or_default().to_string();
            let talk = enter_place(desk, app, &place).await?;
            let which = if talk.is_some() { "this session now works" } else { "the next session will work" };
            Ok(json!({ "talk": talk, "flash": format!("{} {which} on {host}, in {}", crate::remote::MARK, crate::remote::dir_of(&place)), "close": true, "sessions": true }))
        }
        _ => Ok(flash("/ssh <host> [directory] works on a host, /ssh off comes back, /ssh alone lists them")),
    }
}

/// The Obsidian vault: how it is reached, its settings, each changed where it stands, and
/// its notes. It opens whether or not a vault is set or in reach, since that is when its
/// settings are wanted most. `said` is what was just done here, to be said over it.
async fn vault(desk: &Desk, filter: &str, said: Option<String>) -> Result<Value> {
    let cfg = Config::load(&desk.paths)?;
    let set = cfg.obsidian.vault.trim().to_string();
    let root = crate::util::expand_tilde(&set);
    let (folder, exclude) = (cfg.obsidian.folder.clone(), cfg.obsidian.exclude.clone());
    let at = root.clone();
    // A vault on a drive that does not answer is waited for off the thread that draws.
    let (link, notes, known) = tauri::async_runtime::spawn_blocking(move || {
        let known = crate::obsidian::known_vaults();
        if at.as_os_str().is_empty() {
            return (None, None, known);
        }
        let link = crate::obsidian::Link::look(&at);
        let notes = link.there.then(|| crate::obsidian::Vault::at(at, &folder, &exclude).notes());
        (Some(link), notes, known)
    })
    .await?;
    Ok(vault_shown(&cfg, &root, link.as_ref(), notes.as_deref(), &known, filter, said))
}

/// The /vault sheet, from what was found. `link` is None when no vault is set, and `notes`
/// when the vault is not there to be listed.
fn vault_shown(
    cfg: &Config,
    root: &std::path::Path,
    link: Option<&crate::obsidian::Link>,
    notes: Option<&[std::path::PathBuf]>,
    known: &[std::path::PathBuf],
    filter: &str,
    said: Option<String>,
) -> Value {
    let set = cfg.obsidian.vault.trim();
    let there = link.is_some_and(|link| link.there);
    let state = match link {
        None => "No vault is set".to_string(),
        Some(link) => {
            let said = link.describe();
            let mut letters = said.chars();
            letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or(said)
        }
    };
    let about = match link {
        None => "Give its folder under obsidian.vault below, or choose one Obsidian knows.".to_string(),
        Some(link) => [set.to_string(), link.drive_line()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · "),
    };
    let mut connection = json!({ "title": state, "sub": about, "on": there, "bad": link.is_some() && !there });
    if link.is_some() {
        connection["actions"] = json!([{ "label": "Look again", "run": "//vault-look" }]);
    }
    let mut blocks = vec![list("Connection", vec![connection])];

    let items = crate::tui::settings::listing(cfg)
        .into_iter()
        .filter(|s| s.path.first().is_some_and(|table| table == "obsidian"))
        .map(|s| {
            json!({
                "name": s.name, "path": s.path, "help": s.help.join(" "), "kind": s.kind, "value": s.value,
                "default": s.default, "changed": s.default.as_ref().is_some_and(|d| *d != s.value), "at_start": s.at_start,
            })
        })
        .collect::<Vec<_>>();
    blocks.push(json!({ "type": "settings", "title": "Settings", "items": items, "via": "//vault-set" }));

    // The vaults of the Obsidian app, a click from being the one narsil uses.
    let offered = known
        .iter()
        .map(|path| {
            let on = !set.is_empty() && path.as_path() == root;
            let asked = json!({ "path": ["obsidian", "vault"], "text": path.display().to_string() });
            let mut item = json!({ "title": path.display().to_string(), "on": on });
            if on {
                item["badge"] = json!("in use");
            } else {
                item["run"] = json!(format!("//vault-set {asked}"));
            }
            item
        })
        .collect::<Vec<_>>();
    if !offered.is_empty() {
        blocks.push(list("Vaults Obsidian knows", offered));
    }

    let count = notes.map(|notes| notes.len()).unwrap_or(0);
    blocks.push(match notes {
        None if link.is_none() => text("Notes", "Its notes are listed here once a vault is set.", false),
        None => text("Notes", "Its notes are listed here when the vault is in reach again.", false),
        Some([]) => text("Notes", "There are no notes in it yet.", false),
        Some(notes) => list(
            &format!("Notes · {count}"),
            notes.iter().map(|rel| json!({ "title": rel.display().to_string(), "run": format!("//note {}", root.join(rel).display()) })).collect(),
        ),
    });

    let mut made = sheet("vault", "The vault", blocks);
    made["sheet"]["filter"] = json!(filter);
    made["sheet"]["hint"] = json!("A change is kept in config.toml as it is made, and the daemon reads it at once. Type to find a note or a setting.");
    // Whatever was done to bring it here, it is /vault that shows it again.
    made["sheet"]["cmd"] = json!("/vault");
    if let Some(said) = said {
        made["flash"] = json!(said);
    }
    made
}

/// Keep one of the vault's settings, as `//set` does, and show the vault as that leaves it.
async fn vault_keep(desk: &Desk, app: &AppHandle, arg: &str) -> Result<Value> {
    let kept = config_keep(desk, app, arg).await?;
    let mut made = vault(desk, "", kept["flash"].as_str().map(String::from)).await?;
    made["setting"] = kept["setting"].clone();
    Ok(made)
}

/// The kubeconfig contexts there are, the one the cluster is read through marked.
#[cfg(feature = "k8s")]
fn kube_contexts() -> Value {
    let now = crate::k8s::label(crate::k8s::chosen().as_ref());
    let mut items = vec![json!({ "title": crate::k8s::AUTO, "sub": "whatever context the kubeconfig itself is on, as kubectl does", "on": now == crate::k8s::AUTO, "run": format!("/kubeconfig {}", crate::k8s::AUTO) })];
    for c in crate::k8s::listing() {
        items.push(json!({ "title": c.label, "sub": format!("{} · {}", c.server, c.file), "on": c.label == now, "run": format!("/kubeconfig {}", c.label) }));
    }
    let mut made = sheet("kubeconfig", "kubeconfig: the context the cluster is read through", vec![list("", items)]);
    made["sheet"]["filter"] = json!("");
    made
}

#[cfg(feature = "k8s")]
fn kube_keep(desk: &Desk, written: &str) -> Result<Value> {
    let choice = match crate::k8s::resolve(written) {
        Ok(choice) => choice,
        Err(why) => return Ok(flash(why)),
    };
    let label = crate::k8s::label(choice.as_ref());
    let kept = if choice.is_some() { label.clone() } else { String::new() };
    crate::k8s::choose(choice);
    let mut cfg = Config::load(&desk.paths)?;
    cfg.tui.kube_context = kept;
    cfg.save(&desk.paths)?;
    Ok(json!({ "flash": format!("kubeconfig: {label}"), "close": true }))
}

/// The cluster as it was last read, read again when asked for afresh.
#[cfg(feature = "k8s")]
async fn cluster(desk: &Desk, afresh: bool) -> std::result::Result<crate::tui::k8sview::Cluster, String> {
    let mut held = desk.cluster.lock().await;
    if afresh || held.is_none() {
        *held = Some(crate::k8s::cluster().await.map_err(|e| format!("the cluster could not be read: {e}"))?);
    }
    Ok(held.clone().expect("it was just read"))
}

/// The cluster's nodes, as the context in force sees them.
#[cfg(feature = "k8s")]
async fn kube_nodes(desk: &Desk) -> Result<Value> {
    match cluster(desk, true).await {
        Ok(c) => Ok(kube_nodes_shown(&c)),
        Err(why) => Ok(flash(why)),
    }
}

#[cfg(feature = "k8s")]
fn pod_row(p: &crate::tui::k8sview::Pod) -> Value {
    use crate::tui::k8sview::{fmt_age, fmt_cores, fmt_mem};
    let status = match p.status.as_str() {
        "Running" | "Completed" | "Succeeded" => "ok",
        "Pending" | "ContainerCreating" | "PodInitializing" | "Terminating" => "busy",
        _ => "bad",
    };
    json!({
        "cells": [p.name, p.namespace, p.status, format!("{}/{}", p.ready.0, p.ready.1), p.restarts.to_string(), fmt_cores(p.cpu_asked), fmt_mem(p.memory_asked), p.age.map(fmt_age).unwrap_or_default()],
        "status": status,
        "run": format!("//kubepod {}", json!({ "namespace": p.namespace, "pod": p.name })),
    })
}

#[cfg(feature = "k8s")]
const POD_COLUMNS: &[&str] = &["Pod", "Namespace", "Status", "Ready", "Restarts", "CPU asked", "Memory asked", "Age"];

#[cfg(feature = "k8s")]
fn events_block(events: &[crate::tui::k8sview::Event]) -> Option<Value> {
    (!events.is_empty()).then(|| {
        let rows = events
            .iter()
            .map(|e| vec![e.reason.clone(), e.object.clone(), e.message.clone(), if e.count > 1 { format!("×{}", e.count) } else { String::new() }, e.age.map(crate::tui::k8sview::fmt_age).unwrap_or_default()])
            .collect();
        table("Warnings", &["Reason", "On", "What was said", "", "Age"], rows)
    })
}

#[cfg(feature = "k8s")]
fn kube_nodes_shown(cluster: &crate::tui::k8sview::Cluster) -> Value {
    let rows = cluster
        .nodes
        .iter()
        .map(|n| {
            let (state, status) = match (n.ready, n.cordoned) {
                (true, false) => ("ready", "ok"),
                (true, true) => ("cordoned", "warn"),
                (false, _) => ("not ready", "bad"),
            };
            let accel = n.accelerators.kinds.iter().map(|(kind, count)| format!("{count} × {kind}")).collect::<Vec<_>>().join(", ");
            let pods = n.pods.as_ref().map(|p| p.len().to_string()).unwrap_or_else(|| "?".into());
            let used = n.usage.as_ref().map(|u| format!("{} · {}", crate::tui::k8sview::fmt_cores(u.cpu), crate::tui::k8sview::fmt_mem(u.memory))).unwrap_or_else(|| "–".into());
            json!({
                "cells": [n.name, state, n.cpus, n.memory, used, if accel.is_empty() { "–".to_string() } else { accel }, pods],
                "status": status,
                "run": format!("//kubenode {}", n.name),
            })
        })
        .collect::<Vec<_>>();
    let mut blocks = vec![figures(vec![
        ("Nodes", cluster.nodes.len().to_string()),
        ("Ready", cluster.ready().to_string()),
        ("Accelerators", cluster.accelerators().total().to_string()),
        ("Pods waiting for a node", cluster.pending.as_ref().map(|p| p.len().to_string()).unwrap_or_else(|| "?".into())),
    ])];
    blocks.push(json!({ "type": "table", "title": "", "columns": ["Node", "State", "CPUs", "Memory", "In use", "Accelerators", "Pods"], "rows": rows }));
    if let Some(waiting) = cluster.pending.as_ref().filter(|p| !p.is_empty()) {
        blocks.push(json!({ "type": "table", "title": "Waiting for a node", "columns": POD_COLUMNS, "rows": waiting.iter().map(pod_row).collect::<Vec<_>>() }));
    }
    let mut made = sheet("kubenodes", "The cluster", blocks);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["again"] = json!("/kubenodes");
    made["sheet"]["hint"] = json!(format!("context: {} · /kubeconfig chooses another · a node opens", cluster.context.as_deref().unwrap_or("the kubeconfig's own")));
    made
}

/// One node: what it is, what it has, what runs on it, and what it has complained of.
#[cfg(feature = "k8s")]
fn kube_node_shown(cluster: &crate::tui::k8sview::Cluster, name: &str) -> Option<Value> {
    use crate::tui::k8sview::{fmt_age, fmt_cores, fmt_mem, GpuStats};
    let n = cluster.nodes.iter().find(|n| n.name == name)?;
    let state = match (n.ready, n.cordoned) {
        (true, false) => "ready",
        (true, true) => "cordoned",
        (false, _) => "not ready",
    };
    let mut blocks = vec![figures(vec![
        ("State", state.to_string()),
        ("CPUs", match &n.usage { Some(u) => format!("{} of {}", fmt_cores(u.cpu), n.cpus), None => n.cpus.clone() }),
        ("Memory", match &n.usage { Some(u) => format!("{} of {}", fmt_mem(u.memory), n.memory), None => n.memory.clone() }),
        ("Pods", match &n.pods { Some(p) => format!("{} of {}", p.len(), n.info.pod_limit), None => "?".to_string() }),
    ])];
    let mut about = vec![
        vec!["Kubelet".to_string(), n.info.kubelet.clone()],
        vec!["Runtime".to_string(), n.info.runtime.clone()],
        vec!["System".to_string(), format!("{} · {} · {}", n.info.os_image, n.info.kernel, n.info.arch)],
    ];
    if let Some(at) = &n.info.address {
        about.push(vec!["Address".to_string(), at.clone()]);
    }
    if let Some(age) = n.info.age {
        about.push(vec!["Age".to_string(), fmt_age(age)]);
    }
    if !n.accelerators.is_empty() {
        about.push(vec!["Accelerators".to_string(), format!("{} ({} in use)", n.accelerators.shown(), n.in_use.total())]);
    }
    if !n.taints.is_empty() {
        let taints = n.taints.iter().map(|t| match &t.value {
            Some(v) if !v.is_empty() => format!("{}={v}:{}", t.key, t.effect),
            _ => format!("{}:{}", t.key, t.effect),
        });
        about.push(vec!["Taints".to_string(), taints.collect::<Vec<_>>().join(", ")]);
    }
    if !n.conditions.is_empty() {
        about.push(vec!["Conditions".to_string(), n.conditions.join(", ")]);
    }
    blocks.push(table("", &["", ""], about));
    match &n.gpus {
        GpuStats::Found(found) if !found.is_empty() => {
            let rows = found
                .iter()
                .map(|g| {
                    let num = |v: Option<f64>, unit: &str| v.map(|v| format!("{v:.0}{unit}")).unwrap_or_else(|| "–".into());
                    let mem = match (g.mem_used, g.mem_free) {
                        (Some(used), Some(free)) => format!("{used} of {} MiB", used + free),
                        _ => "–".to_string(),
                    };
                    vec![g.index.clone(), g.model.clone(), num(g.util, "%"), mem, num(g.temp, "°C"), num(g.power, " W")]
                })
                .collect();
            blocks.push(table("Accelerators", &["#", "Model", "Busy", "Memory", "Heat", "Power"], rows));
        }
        GpuStats::Missing(why) => blocks.push(text("Accelerators", why.clone(), false)),
        _ => {}
    }
    match &n.pods {
        Some(pods) if !pods.is_empty() => blocks.push(json!({ "type": "table", "title": "Pods", "columns": POD_COLUMNS, "rows": pods.iter().map(pod_row).collect::<Vec<_>>() })),
        Some(_) => blocks.push(text("Pods", "Nothing runs on it.", false)),
        None => blocks.push(text("Pods", "Its pods could not be listed.", false)),
    }
    blocks.extend(events_block(&n.events));
    if !n.labels.is_empty() {
        blocks.push(table("Labels", &["Label", "Value"], n.labels.iter().map(|(k, v)| vec![k.clone(), v.clone()]).collect()));
    }
    let mut made = sheet(&format!("kubenode {name}"), name, blocks);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["deeper"] = json!(true);
    made["sheet"]["hint"] = json!("A pod opens: its containers, its warnings and its logs.");
    Some(made)
}

/// One pod: its containers, each a click from its logs, and its warnings.
#[cfg(feature = "k8s")]
fn kube_pod_shown(cluster: &crate::tui::k8sview::Cluster, namespace: &str, name: &str) -> Option<Value> {
    use crate::tui::k8sview::{fmt_age, fmt_cores, fmt_mem};
    let p = cluster.nodes.iter().filter_map(|n| n.pods.as_ref()).flatten().chain(cluster.pending.iter().flatten()).find(|p| p.name == name && p.namespace == namespace)?;
    let mut blocks = vec![figures(vec![
        ("Status", p.status.clone()),
        ("Ready", format!("{} of {}", p.ready.0, p.ready.1)),
        ("Restarts", p.restarts.to_string()),
        ("Age", p.age.map(fmt_age).unwrap_or_else(|| "?".into())),
    ])];
    let mut about = vec![
        vec!["Namespace".to_string(), p.namespace.clone()],
        vec!["Node".to_string(), p.node.clone().unwrap_or_else(|| "none yet".into())],
        vec!["Asked for".to_string(), format!("{} · {}", fmt_cores(p.cpu_asked), fmt_mem(p.memory_asked))],
        vec!["Quality of service".to_string(), p.qos.clone()],
    ];
    if let Some(u) = &p.usage {
        about.push(vec!["In use".to_string(), format!("{} · {}", fmt_cores(u.cpu), fmt_mem(u.memory))]);
    }
    if let Some(owner) = &p.owner {
        about.push(vec!["Owned by".to_string(), owner.clone()]);
    }
    if let Some(said) = &p.message {
        about.push(vec!["It says".to_string(), said.clone()]);
    }
    blocks.push(table("", &["", ""], about));
    let containers = p
        .containers
        .iter()
        .map(|c| json!({ "title": c.name, "sub": "its logs, the last of them", "run": format!("//kubelogs {}", json!({ "namespace": p.namespace, "pod": p.name, "container": c.name })) }))
        .collect::<Vec<_>>();
    if !containers.is_empty() {
        blocks.push(list("Containers", containers));
    }
    blocks.extend(events_block(&p.events));
    let mut made = sheet(&format!("kubepod {namespace}/{name}"), name, blocks);
    made["sheet"]["deeper"] = json!(true);
    Some(made)
}

#[cfg(feature = "k8s")]
async fn kube_deeper(desk: &Desk, cmd: &str, arg: &str) -> Result<Value> {
    let gone = || flash("it is no longer in the cluster: /kubenodes reads it again");
    match cmd {
        "//kubenode" => match cluster(desk, false).await {
            Ok(c) => Ok(kube_node_shown(&c, arg).unwrap_or_else(gone)),
            Err(why) => Ok(flash(why)),
        },
        "//kubepod" => {
            let asked: Value = serde_json::from_str(arg)?;
            match cluster(desk, false).await {
                Ok(c) => Ok(kube_pod_shown(&c, asked["namespace"].as_str().unwrap_or(""), asked["pod"].as_str().unwrap_or("")).unwrap_or_else(gone)),
                Err(why) => Ok(flash(why)),
            }
        }
        _ => {
            let asked: Value = serde_json::from_str(arg)?;
            let word = |k: &str| asked[k].as_str().unwrap_or("").to_string();
            let key = crate::tui::k8sview::LogKey { namespace: word("namespace"), pod: word("pod"), container: word("container") };
            let lines = match crate::k8s::logs(&key).await {
                Ok(lines) if lines.is_empty() => "It has written nothing.".to_string(),
                Ok(lines) => lines.join("\n"),
                Err(e) => format!("The logs could not be read: {e:#}"),
            };
            let mut made = sheet(&format!("kubelogs {arg}"), &format!("{} · {}", key.pod, key.container), vec![text("", crate::secrets::kept(&lines), true)]);
            made["sheet"]["deeper"] = json!(true);
            made["sheet"]["end"] = json!(true);
            made["sheet"]["again"] = json!(format!("//kubelogs {arg}"));
            Ok(made)
        }
    }
}

/// A pack's command: its tool is called with what was typed after it.
async fn pack_call(desk: &Desk, app: &AppHandle, pc: &crate::pack::PackCommand, arg: &str) -> Result<Value> {
    let title = if arg.is_empty() { pc.name.clone() } else { format!("{} {arg}", pc.name) };
    pack_page(desk, app, &pc.server, &pc.tool, pc.input_for(arg), &title, false).await
}

/// A page a row of a pack's table opens: `{server, tool, input, title}`.
async fn pack_deeper(desk: &Desk, app: &AppHandle, arg: &str) -> Result<Value> {
    let asked: Value = serde_json::from_str(arg)?;
    let word = |k: &str| asked[k].as_str().unwrap_or("").to_string();
    pack_page(desk, app, &word("server"), &word("tool"), asked["input"].clone(), &word("title"), asked["deeper"] == true).await
}

async fn pack_page(desk: &Desk, app: &AppHandle, server: &str, tool: &str, input: Value, title: &str, deeper: bool) -> Result<Value> {
    let call = Command::McpCall { server: server.to_string(), tool: tool.to_string(), input: input.clone() };
    let said = desk.conn(app).await?.call(call).await?;
    let mut made = pack_shown(&said, server, title);
    let again = json!({ "server": server, "tool": tool, "input": input, "title": title, "deeper": deeper });
    made["sheet"]["id"] = json!(format!("pack {server} {tool} {input}"));
    made["sheet"]["hint"] = json!(match made["sheet"]["hint"].as_str() {
        Some(sub) if !sub.is_empty() => format!("{sub} · {server} · {tool}"),
        _ => format!("{server} · {tool}"),
    });
    made["sheet"]["deeper"] = json!(deeper);
    made["sheet"]["again"] = json!(format!("//packcall {again}"));
    Ok(made)
}

/// What a pack's tool said, as a sheet: the table it drew (`narsil.view`), whose rows
/// open calls to the same server and no other, or its words.
fn pack_shown(said: &Value, server: &str, title: &str) -> Value {
    let words = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(a) => a.iter().map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    };
    if said["is_error"] == true {
        let why = said["text"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("It failed, and did not say why.");
        return sheet("pack", title, vec![text("It failed", crate::secrets::kept(why), true)]);
    }
    let Some(view) = said.get("structured").filter(|s| s.get("narsil.view").is_some()) else {
        let mut body = said["text"].as_str().unwrap_or("").trim().to_string();
        if body.is_empty() && !said["structured"].is_null() {
            body = serde_json::to_string_pretty(&said["structured"]).unwrap_or_default();
        }
        if body.is_empty() {
            body = "It answered with nothing.".into();
        }
        return sheet("pack", title, vec![text("", crate::secrets::kept(&body), true)]);
    };
    let columns: Vec<String> = view["columns"].as_array().into_iter().flatten().map(words).collect();
    let rows = view["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let cells: Vec<String> = r["cells"].as_array().into_iter().flatten().map(words).collect();
            let run = r["open"]["tool"].as_str().map(|tool| {
                let input = if r["open"]["input"].is_object() { r["open"]["input"].clone() } else { json!({}) };
                let to = json!({ "server": server, "tool": tool, "input": input, "title": cells.first().cloned().unwrap_or_else(|| tool.to_string()), "deeper": true });
                format!("//packcall {to}")
            });
            json!({ "cells": cells, "status": r["status"].as_str().unwrap_or(""), "run": run })
        })
        .collect::<Vec<_>>();
    let mut blocks = vec![json!({ "type": "table", "title": "", "columns": columns, "rows": rows, "words": true })];
    let notes: Vec<String> = view["notes"].as_array().into_iter().flatten().map(words).collect();
    if !notes.is_empty() {
        blocks.push(text("", notes.join("\n"), false));
    }
    let mut made = sheet("pack", view["title"].as_str().filter(|t| !t.is_empty()).unwrap_or(title), blocks);
    made["sheet"]["filter"] = json!("");
    made["sheet"]["hint"] = json!(view["subtitle"].as_str().unwrap_or(""));
    made
}

async fn need_session(desk: &Desk) -> Result<String> {
    desk.talk.lock().await.session.as_ref().map(|s| s.id.clone()).ok_or_else(|| anyhow!("no session open yet"))
}

async fn set_model(desk: &Desk, app: &AppHandle, model: &str) -> Result<Value> {
    let Some(id) = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone()) else {
        *desk.pending_model.lock().await = Some(model.to_string());
        return Ok(json!({ "flash": format!("the next session will use {model}"), "close": true }));
    };
    let said = desk.conn(app).await?.call(Command::SetModel { session: id, model: model.to_string() }).await?;
    let mut talk = desk.talk.lock().await;
    let note = if said["deferred"] == true { format!("{model} takes over at the next step") } else { format!("now using {model}") };
    Ok(json!({ "flash": note, "close": true, "talk": refreshed(desk, &mut talk).await }))
}

/// Do what was typed after a `/`, or what a row of a sheet was clicked for.
/// Answers with what the window is to do about it: open a sheet, say a line,
/// show the conversation as it now is, put something where the typing is.
pub(super) async fn run(desk: &Desk, app: &AppHandle, typed: &str) -> Result<Value> {
    let typed = typed.trim();
    let (cmd, arg) = typed.split_once(char::is_whitespace).map(|(c, a)| (c, a.trim())).unwrap_or((typed, ""));
    match cmd {
        "/help" | "/?" => Ok(help()),
        "/model" | "/models" => {
            // A complete `provider/model-id` switches at once; anything else opens the list.
            let provider = arg.split_once('/').map(|(p, _)| p).unwrap_or_default();
            if Config::load(&desk.paths)?.providers.contains_key(provider) && !arg.contains(char::is_whitespace) {
                set_model(desk, app, arg).await
            } else {
                models(desk, app, None, arg).await
            }
        }
        "/provider" | "/providers" if arg.is_empty() => providers(desk, app).await,
        "/provider" | "/providers" => models(desk, app, Some(arg), "").await,
        "//default-model" | "//subagent-model" => {
            let role = if cmd == "//default-model" { "default" } else { "subagent" };
            desk.conn(app).await?.call(Command::SetConfigModel { role: role.into(), model: arg.to_string() }).await?;
            Ok(flash(if role == "default" { format!("new sessions will use {arg} (saved to config.toml)") } else { format!("subagents will use {arg} (saved to config.toml)") }))
        }
        "/usage" => usage(desk).await,
        "/stats" => stats(desk).await,
        "/trace" | "//trace" => trace(desk, arg).await,
        "//tracestep" => trace_step(desk, arg).await,
        "/packs" => Ok(packs::sheet(desk)),
        "//pack" => packs::run(desk, app, arg).await,
        "/sessions" | "/resume" if arg.is_empty() => sessions(desk),
        "/resume" | "//open" => {
            let id = desk.store.resolve_session(arg)?;
            Ok(json!({ "talk": desk.show(app, &id).await?, "close": true }))
        }
        "/goals" => goals(desk),
        "/goal" if arg.is_empty() => goals(desk),
        "/goal" => {
            let cwd = desk.talk.lock().await.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| desk.open.cwd.clone());
            desk.conn(app).await?.call(Command::GoalAdd { objective: arg.to_string(), cwd, model: None }).await?;
            Ok(json!({ "flash": "goal started: it works on its own, and /goals shows where it is", "sessions": true }))
        }
        "//goal" => {
            let (action, id) = arg.split_once(' ').ok_or_else(|| anyhow!("which goal?"))?;
            let (id, sure) = agreed(id);
            // Cancelling is not taken back, so it is asked about first.
            if action == "cancel" && !sure {
                let goal = desk.store.goal_get(&desk.store.resolve_goal(id)?)?.ok_or_else(|| anyhow!("that goal is no longer there"))?;
                return Ok(json!({ "ask": {
                    "title": "Cancel this goal?",
                    "text": format!("“{}”\n\nnarsil stops working on it, and it cannot be set going again. What has been done so far stays, and so does the conversation.", first_line(&goal.objective, 200)),
                    "yes": "Cancel the goal",
                    "no": "Keep it",
                    "danger": true,
                    "run": format!("//goal cancel {} yes", goal.id),
                } }));
            }
            desk.conn(app).await?.call(Command::GoalAction { id: id.to_string(), action: action.to_string() }).await?;
            let mut shown = goals(desk)?;
            if action == "cancel" {
                shown["flash"] = json!("goal cancelled");
            }
            Ok(shown)
        }
        "//delete" => delete(app, desk, arg).await,
        "//deleteall" => delete_all(app, desk, arg).await,
        "/memory" | "/mem" => memory(desk, arg).await,
        "/remember" => {
            if arg.is_empty() {
                return Ok(json!({ "flash": "say what should always be known", "insert": "/remember " }));
            }
            let cfg = Config::load(&desk.paths)?;
            let source = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone());
            let title = first_line(arg, 60);
            let entry = crate::memory::Entry { scope: "global", kind: "user", title: &title, body: arg, source: source.as_deref() };
            let saved = crate::memory::save(&desk.store, &cfg, &desk.paths, &entry)?;
            Ok(flash(if saved.held {
                format!("remembered as #{} (held: the memory folder is not reachable right now)", saved.id)
            } else {
                format!("remembered as #{}; new sessions will see it", saved.id)
            }))
        }
        "/forget" => {
            let id: i64 = arg.trim_start_matches('#').parse().map_err(|_| anyhow!("usage: /forget <id>"))?;
            let cfg = Config::load(&desk.paths)?;
            if !crate::memory::delete(&desk.store, &cfg, &desk.paths, id)? {
                return Ok(flash(format!("there is no memory #{id}")));
            }
            let mut after = memory(desk, "").await?;
            after["flash"] = json!(format!("forgot #{id}"));
            Ok(after)
        }
        "/mcp" => mcp(desk, app, None).await,
        "//mcp" => {
            let did = arg.split_once(' ').ok_or_else(|| anyhow!("which server?"))?;
            mcp(desk, app, Some(did)).await
        }
        "/agents" => agents(desk, app).await,
        "/doctor" => doctor(desk).await,
        "/continue" | "/c" => {
            let id = need_session(desk).await?;
            let said = desk.conn(app).await?.call(Command::Resume { session: id }).await?;
            Ok(if said["resumed"] == "goal" { flash("goal resumed") } else { json!({}) })
        }
        "/resend" => {
            let id = need_session(desk).await?;
            let said = desk.conn(app).await?.call(Command::Resend { session: id, text: arg.to_string() }).await?;
            Ok(flash(said["resent"].as_str().unwrap_or("sending that prompt again")))
        }
        "/compact" => {
            let id = need_session(desk).await?;
            let conn = desk.conn(app).await?;
            // It takes as long as a reply does, and says so itself in the conversation.
            tauri::async_runtime::spawn(async move {
                let _ = conn.call(Command::Compact { session: id }).await;
            });
            Ok(json!({}))
        }
        "/pause" => {
            let id = need_session(desk).await?;
            desk.conn(app).await?.call(Command::Interrupt { session: id }).await?;
            Ok(json!({}))
        }
        "/auto" | "/ask" => {
            let mode = cmd.trim_start_matches('/');
            let Some(id) = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone()) else {
                *desk.pending_mode.lock().await = Some(mode.to_string());
                return Ok(flash(format!("the next session will start in {mode} mode")));
            };
            desk.conn(app).await?.call(Command::SetMode { session: id, mode: mode.to_string() }).await?;
            let mut talk = desk.talk.lock().await;
            let said = if mode == "auto" { "tools now run without asking in this session" } else { "tools now ask before running in this session" };
            Ok(json!({ "flash": said, "talk": refreshed(desk, &mut talk).await }))
        }
        "/title" => {
            let id = need_session(desk).await?;
            if arg.is_empty() {
                return Ok(json!({ "flash": "say what to call it", "insert": "/title " }));
            }
            desk.store.set_title(&id, arg)?;
            let mut talk = desk.talk.lock().await;
            Ok(json!({ "talk": refreshed(desk, &mut talk).await, "sessions": true }))
        }
        "/reload" => {
            desk.conn(app).await?.call(Command::Reload).await?;
            Ok(flash("configuration reloaded"))
        }
        "/new" | "/clearsession" => {
            let mut talk = desk.talk.lock().await;
            *talk = Talk::default();
            Ok(json!({ "talk": talk.patch(true) }))
        }
        "/clear" => {
            // The page is blanked; the session, and everything in it, stays.
            let mut talk = desk.talk.lock().await;
            talk.entries.clear();
            Ok(json!({ "talk": talk.patch(true) }))
        }
        "/cd" => {
            let here = desk.here().await;
            let away = crate::remote::split(&here).is_some();
            let dir = if !arg.is_empty() {
                arg.to_string()
            } else if away {
                // On another machine there is no window to choose a directory of it in.
                return Ok(json!({ "flash": "say which directory of that machine", "insert": "/cd " }));
            } else {
                // No directory said: the system's own window for choosing one.
                match native::choose_directory(app, "Work in a directory", &here).await {
                    Some(chosen) => chosen,
                    None if std::env::var_os("NARSIL_UI_QUIET").is_some() => return Ok(json!({ "flash": "say which directory", "insert": "/cd " })),
                    None => return Ok(json!({})),
                }
            };
            let open = desk.talk.lock().await.session.as_ref().map(|s| s.id.clone());
            let Some(id) = open else {
                // No session yet: the next one starts there.
                if away {
                    bail!("say something first: a session on that machine is moved once it is begun");
                }
                let target = crate::tools::resolve(&here, &dir);
                if !target.is_dir() {
                    bail!("{} is not a directory", target.display());
                }
                let target = std::fs::canonicalize(&target).unwrap_or(target).to_string_lossy().into_owned();
                *desk.place.lock().await = Some(target.clone());
                return Ok(json!({ "flash": format!("the next session will work in {target}"), "cwd": target }));
            };
            desk.conn(app).await?.call(Command::SetDir { session: id, dir }).await?;
            let mut talk = desk.talk.lock().await;
            Ok(json!({ "talk": refreshed(desk, &mut talk).await, "sessions": true }))
        }
        "/theme" => {
            if arg.is_empty() {
                return Ok(themes(desk));
            }
            let Some(name) = native::theme_named(arg) else { return Ok(flash(format!("there is no theme called {arg}: /theme lists them"))) };
            native::keep_theme(&desk.paths, &name)?;
            Ok(json!({ "theme": name, "flash": format!("theme: {name}"), "close": true }))
        }
        "/logs" => logs(desk, arg).await,
        "/config" => config(desk),
        "//set" => config_keep(desk, app, arg).await,
        "//open-config" => {
            native::open_file(&desk.paths.config_file())?;
            Ok(flash("opened in your editor; /reload takes up what you change"))
        }
        "/keys" => Ok(keys()),
        "/budget" => {
            let Some(goal) = goal_here(desk).await? else { return Ok(flash("there is no goal at work in this session")) };
            let items = BUDGETS.iter().map(|(label, action)| json!({ "title": label, "run": format!("//budget {} {action}", goal.id) })).collect();
            let mut made = sheet("budget", "How long may it go on?", vec![list("", items)]);
            made["sheet"]["hint"] = json!(first_line(&goal.objective, 120));
            Ok(made)
        }
        "//budget" => {
            let (id, action) = arg.split_once(' ').ok_or_else(|| anyhow!("which goal?"))?;
            let said = desk.conn(app).await?.call(Command::GoalAction { id: id.to_string(), action: action.to_string() }).await?;
            let told = said["said"].as_str().or_else(|| said["note"].as_str()).map(str::to_string).unwrap_or_else(|| format!("goal: {action}"));
            Ok(json!({ "flash": told, "close": true }))
        }
        "/cleargoal" => {
            if desk.talk.lock().await.run_state == "running" {
                return Ok(flash("it is working: Esc to interrupt, then /cleargoal"));
            }
            let conn = desk.conn(app).await?;
            if let Some(goal) = goal_here(desk).await?.filter(|g| matches!(g.status.as_str(), "active" | "blocked" | "paused")) {
                conn.call(Command::GoalAction { id: goal.id, action: "cancel".into() }).await?;
            }
            let cwd = desk.talk.lock().await.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| desk.open.cwd.clone());
            let said = conn.call(Command::WorkClear { cwd }).await?;
            Ok(flash(match said["dropped"].as_array().map(|a| a.len()).unwrap_or(0) {
                0 => "cleared: nothing was unfinished".to_string(),
                1 => "cleared: 1 unfinished item dropped; what was done stays on record".to_string(),
                n => format!("cleared: {n} unfinished items dropped; what was done stays on record"),
            }))
        }
        "/back" => {
            let Some(parent) = desk.talk.lock().await.session.as_ref().and_then(|s| s.parent_id.clone()) else {
                return Ok(flash("this is not a subagent's session"));
            };
            Ok(json!({ "talk": desk.show(app, &parent).await?, "sessions": true }))
        }
        "/files" | "//files" => files(desk, arg).await,
        "//file" => file(arg),
        "//open-file" => {
            native::open_file(std::path::Path::new(arg))?;
            Ok(flash("opened in your editor"))
        }
        "//note" => note(desk, arg, false),
        "//notelink" => note(desk, arg, true),
        "//obsidian" => {
            native::open_in_obsidian(std::path::Path::new(arg))?;
            Ok(flash("handed to Obsidian"))
        }
        "//packcall" => pack_deeper(desk, app, arg).await,
        "/ssh" => ssh(desk, app, arg).await,
        "/vault" => vault(desk, arg, None).await,
        "//vault-look" => vault(desk, "", Some("looked again".into())).await,
        "//vault-set" => vault_keep(desk, app, arg).await,
        "/phone" => phone(desk, app, arg).await,
        #[cfg(feature = "k8s")]
        "/kubeconfig" => {
            if arg.is_empty() {
                Ok(kube_contexts())
            } else {
                kube_keep(desk, arg)
            }
        }
        #[cfg(feature = "k8s")]
        "/kubenodes" | "/k8snodes" => kube_nodes(desk).await,
        #[cfg(feature = "k8s")]
        "//kubenode" | "//kubepod" | "//kubelogs" => kube_deeper(desk, cmd, arg).await,
        #[cfg(not(feature = "k8s"))]
        "/kubeconfig" | "/kubenodes" | "/k8snodes" => Ok(flash("this build of narsil was made without Kubernetes")),
        "/voice" => {
            let cfg = Config::load(&desk.paths)?;
            let mut held = desk.recorder.lock().await;
            match held.take() {
                Some(recording) => {
                    drop(held);
                    let said = recording.finish(&cfg.voice).await?;
                    Ok(json!({ "add": format!("{} ", said.trim()), "flash": "written down", "voice": false }))
                }
                None => {
                    *held = Some(crate::voice::Recorder::start(&cfg.voice, &desk.paths)?);
                    Ok(json!({ "flash": "recording: /voice again writes down what was said", "voice": true }))
                }
            }
        }
        "/daemonrestart" => {
            let version = desk.restart(app).await?;
            Ok(json!({ "flash": format!("the daemon was restarted: it is narsil {version}"), "sessions": true }))
        }
        // The page of the first opening, with what was answered then as what it offers.
        "/setup" | "/wizard" => Ok(json!({ "setup": super::welcome::questions(desk, true).await? })),
        // The panel is the window's own to show or hide: it is only told to.
        "/panel" => Ok(json!({ "panel": "toggle" })),
        "/quit" | "/exit" | "/q" => {
            app.exit(0);
            Ok(json!({}))
        }
        other if NOT_YET.contains(&other) => Ok(flash(format!("{other} is not in the window yet; it is in the TUI"))),
        other if complete::pack_command(other).is_some() => match complete::pack_command(other) {
            Some(pc) => pack_call(desk, app, pc, arg).await,
            None => Ok(flash(format!("unknown command {other}; /help lists them"))),
        },
        other => Ok(flash(format!("unknown command {other}; /help lists them"))),
    }
}

/// The commands as they are offered while one is being typed.
pub(super) fn offered() -> Vec<Value> {
    complete::commands().iter().map(|c| json!({ "name": c.name, "args": c.args, "does": c.does, "here": !NOT_YET.contains(&c.name) })).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(id: i64, kind: &str, what: &str, dur: i64, data: Value) -> crate::store::SpanRow {
        crate::store::SpanRow {
            id,
            parent: None,
            root: "root".into(),
            session: "root".into(),
            agent: String::new(),
            goal: String::new(),
            kind: kind.into(),
            what: what.into(),
            start_ms: id * 1000,
            dur_ms: Some(dur),
            ok: data.get("failed").is_none(),
            data,
        }
    }

    #[test]
    fn the_vault_sheet_has_its_connection_its_settings_and_its_notes() {
        use crate::obsidian::Link;
        use std::path::{Path, PathBuf};
        let mut cfg = Config::default();
        let known = [PathBuf::from("/home/me/nas/Vault"), PathBuf::from("/home/me/Other")];
        let titles = |made: &Value| made["sheet"]["blocks"].as_array().unwrap().iter().map(|b| b["title"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>();

        // No vault set: it still opens, with the settings and the vaults there are to choose.
        let made = vault_shown(&cfg, Path::new(""), None, None, &known, "", None);
        assert_eq!(titles(&made), ["Connection", "Settings", "Vaults Obsidian knows", "Notes"]);
        let blocks = &made["sheet"]["blocks"];
        assert_eq!(blocks[0]["items"][0]["title"], "No vault is set");
        assert!(blocks[0]["items"][0]["actions"].is_null());
        let settings = blocks[1]["items"].as_array().unwrap();
        assert!(settings.iter().any(|s| s["name"] == "obsidian.vault") && settings.iter().all(|s| s["path"][0] == "obsidian"), "{settings:?}");
        assert_eq!(blocks[1]["via"], "//vault-set");
        let choose = blocks[2]["items"][0]["run"].as_str().unwrap();
        let asked: Value = serde_json::from_str(choose.strip_prefix("//vault-set ").unwrap()).unwrap();
        assert_eq!(asked, json!({ "path": ["obsidian", "vault"], "text": "/home/me/nas/Vault" }));

        // Away: why is said, it can be looked for again, and the settings are still there to change.
        cfg.obsidian.vault = "/home/me/nas/Vault".into();
        let root = Path::new("/home/me/nas/Vault");
        let away = Link { there: false, waiting: false, drive: Some(("10.0.0.7:/vol".into(), "nfs".into())), server: Some(("10.0.0.7".into(), false)) };
        let made = vault_shown(&cfg, root, Some(&away), None, &known, "", Some("looked again".into()));
        let blocks = &made["sheet"]["blocks"];
        let row = &blocks[0]["items"][0];
        assert_eq!(row["title"], "Away: 10.0.0.7 cannot be reached from this network");
        assert!(row["sub"].as_str().unwrap().contains("nfs from 10.0.0.7:/vol") && row["bad"] == true, "{row}");
        assert_eq!(row["actions"][0]["run"], "//vault-look");
        assert_eq!(blocks[1]["type"], "settings");
        assert_eq!(blocks[2]["items"][0]["badge"], "in use");
        assert!(blocks[2]["items"][0]["run"].is_null() && blocks[3]["type"] == "text");
        assert_eq!(made["flash"], "looked again");
        assert_eq!(made["sheet"]["cmd"], "/vault");

        // There: its notes, each a click from being read.
        let there = Link { there: true, ..Default::default() };
        let notes = [PathBuf::from("People/Ada.md")];
        let made = vault_shown(&cfg, root, Some(&there), Some(&notes), &[], "ada", None);
        let blocks = &made["sheet"]["blocks"];
        assert_eq!(titles(&made), ["Connection", "Settings", "Notes · 1"]);
        assert_eq!(blocks[0]["items"][0]["title"], "Connected");
        assert_eq!(blocks[2]["items"][0]["run"], "//note /home/me/nas/Vault/People/Ada.md");
        assert_eq!(made["sheet"]["filter"], "ada");
    }

    #[test]
    fn a_notes_links_open_the_notes_they_name_and_code_is_left_as_written() {
        let made = with_note_links("See [[Retry design]] and [[People/Harbour board|the board]].\n```\nlet a = [[1]];\n```\n    [[indented code]]\nAn open [[ is left.\n");
        assert!(made.contains("[Retry design](narsil-note:Retry%20design)"), "{made}");
        assert!(made.contains("[the board](narsil-note:People/Harbour%20board)"), "{made}");
        assert!(made.contains("let a = [[1]];") && made.contains("    [[indented code]]") && made.contains("An open [[ is left."), "{made}");
        // What the link carries is the name again, whatever letters it has.
        assert_eq!(percent_decoded("People/Harbour%20board"), "People/Harbour board");
        assert_eq!(percent_decoded("Caf%C3%A9 100%"), "Café 100%");
    }

    #[test]
    fn a_meter_shares_a_whole_among_the_parts_that_have_any() {
        let made = meter("What was sent", "", vec![("cache".into(), "3k".into(), 3000), ("written".into(), "0".into(), 0), ("new".into(), "1k".into(), 1000)]);
        let parts = made["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!((parts[0]["label"].as_str(), parts[0]["part"].as_f64()), (Some("cache"), Some(0.75)));
        assert_eq!(parts[1]["part"].as_f64(), Some(0.25));
    }

    #[test]
    fn calls_are_gathered_by_name_with_the_one_that_took_longest_first() {
        let spans = vec![
            span(1, "tool_call", "bash", 200, json!({ "summary": "cargo test" })),
            span(2, "tool_call", "read_file", 10, json!({ "summary": "src/main.rs" })),
            span(3, "tool_call", "bash", 900, json!({ "summary": "cargo build", "failed": true })),
            span(4, "model_call", "scripted", 400, json!({ "input_tokens": 2000, "output_tokens": 50, "cache_read": 500, "ttft_ms": 120 })),
        ];
        let tools = calls_by_name(&spans, "tool_call", 0);
        assert_eq!(tools.len(), 2);
        let cells = |row: &Value| row["cells"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect::<Vec<_>>();
        // bash: two calls, one of them failed, 1.1s in all; it is the measure the others are drawn against.
        assert_eq!(cells(&tools[0])[..3], ["bash", "2", "1"]);
        assert_eq!((tools[0]["part"].as_f64(), tools[0]["status"].as_str()), (Some(1.0), Some("bad")));
        // It unfolds to its calls, slowest first, and opens the trace at the slowest.
        assert!(tools[0]["more"][0].as_str().unwrap().ends_with("cargo build"), "{}", tools[0]["more"]);
        assert_eq!(tools[0]["run"].as_str(), Some("//trace 3"));
        assert_eq!((cells(&tools[1])[..3].to_vec(), tools[1]["status"].as_str()), (vec!["read_file".to_string(), "1".into(), String::new()], Some("")));
        assert!(tools[1]["part"].as_f64().unwrap() < 0.05);
        // A model's row carries its tokens, and unfolds to how much was read from cache.
        let models = calls_by_name(&spans, "model_call", 0);
        assert_eq!(cells(&models[0]).last().map(String::as_str), Some("2.0k / 50"));
        assert!(models[0]["more"][0].as_str().unwrap().starts_with("500 read from cache"), "{}", models[0]["more"]);
    }

    #[cfg(feature = "k8s")]
    #[test]
    fn a_node_opens_from_the_cluster_and_a_pod_from_the_node() {
        use crate::tui::k8sview::{Cluster, Container, Event, Node, Pod};
        let pod = Pod {
            name: "api-7d9".into(),
            namespace: "shop".into(),
            status: "CrashLoopBackOff".into(),
            ready: (0, 1),
            restarts: 12,
            node: Some("gpu-a".into()),
            containers: vec![Container { name: "api".into(), ..Default::default() }],
            events: vec![Event { reason: "BackOff".into(), object: "pod/api-7d9".into(), message: "restarting failed container".into(), count: 4, ..Default::default() }],
            ..Default::default()
        };
        let node = Node { name: "gpu-a".into(), ready: true, cordoned: true, cpus: "32".into(), memory: "128Gi".into(), pods: Some(vec![pod]), ..Default::default() };
        let cluster = Cluster { context: Some("lab".into()), nodes: vec![node], ..Default::default() };

        let all = kube_nodes_shown(&cluster);
        let row = &all["sheet"]["blocks"][1]["rows"][0];
        assert_eq!((row["cells"][0].as_str(), row["cells"][1].as_str(), row["status"].as_str()), (Some("gpu-a"), Some("cordoned"), Some("warn")));
        assert_eq!(row["run"], "//kubenode gpu-a");
        assert!(all["sheet"]["hint"].as_str().unwrap().contains("context: lab"));

        let one = kube_node_shown(&cluster, "gpu-a").expect("the node is there");
        assert_eq!(one["sheet"]["deeper"], true, "it is reached from the cluster, and goes back to it");
        let pods = one["sheet"]["blocks"].as_array().unwrap().iter().find(|b| b["title"] == "Pods").expect("its pods are listed");
        assert_eq!(pods["rows"][0]["status"], "bad");
        let open = pods["rows"][0]["run"].as_str().unwrap();
        let asked: Value = serde_json::from_str(open.strip_prefix("//kubepod ").unwrap()).unwrap();
        assert_eq!((asked["namespace"].as_str(), asked["pod"].as_str()), (Some("shop"), Some("api-7d9")));
        assert!(kube_node_shown(&cluster, "gone").is_none());

        let p = kube_pod_shown(&cluster, "shop", "api-7d9").expect("the pod is there");
        let blocks = p["sheet"]["blocks"].as_array().unwrap();
        let logs = blocks.iter().find(|b| b["title"] == "Containers").unwrap()["items"][0]["run"].as_str().unwrap().to_string();
        assert!(logs.starts_with("//kubelogs ") && logs.contains("\"container\":\"api\""), "{logs}");
        assert!(blocks.iter().any(|b| b["title"] == "Warnings" && b["rows"][0][0] == "BackOff"));
        assert!(kube_pod_shown(&cluster, "other", "api-7d9").is_none());
    }

    #[test]
    fn a_packs_table_is_drawn_and_its_rows_open_calls_to_the_same_server_only() {
        let said = json!({ "text": "", "is_error": false, "structured": {
            "narsil.view": 1, "title": "Sites", "subtitle": "all stages", "columns": ["Site", "Racks"], "notes": ["enter opens a site"],
            "rows": [
                { "cells": ["ald1", 12], "status": "ok", "open": { "tool": "site", "input": { "id": "ald1" }, "server": "someone-elses" } },
                { "cells": ["bru2", 3], "status": "warn" },
            ],
        }});
        let made = pack_shown(&said, "acme-inv", "/sites");
        assert_eq!(made["sheet"]["title"], "Sites");
        let rows = &made["sheet"]["blocks"][0]["rows"];
        assert_eq!(rows[0]["cells"], json!(["ald1", "12"]));
        let open: Value = serde_json::from_str(rows[0]["run"].as_str().unwrap().strip_prefix("//packcall ").unwrap()).unwrap();
        assert_eq!((open["server"].as_str(), open["tool"].as_str(), open["deeper"].as_bool()), (Some("acme-inv"), Some("site"), Some(true)));
        assert!(rows[1]["run"].is_null(), "a row that opens nothing is not a click");

        let failed = pack_shown(&json!({ "text": "not signed in", "is_error": true, "structured": null }), "acme-inv", "/sites");
        assert_eq!(failed["sheet"]["blocks"][0]["title"], "It failed");
        let words = pack_shown(&json!({ "text": "12 racks", "is_error": false, "structured": null }), "acme-inv", "/sites");
        assert_eq!(words["sheet"]["blocks"][0]["text"], "12 racks");
    }

    #[test]
    fn every_command_of_the_tui_is_answered_here_or_owned_up_to() {
        for c in complete::COMMANDS {
            let (here, later) = (ANSWERED.contains(&c.name), NOT_YET.contains(&c.name));
            assert!(here || later, "{} is a command of the TUI that the window neither answers nor lists as still to come", c.name);
            assert!(!(here && later), "{} is listed both as answered and as still to come", c.name);
        }
        for alias in complete::ALIASES {
            assert!(ANSWERED.contains(alias) || NOT_YET.contains(alias), "{alias} is another name for a command, and the window knows nothing of it");
        }
    }
}
