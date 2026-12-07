//! The window a pack's command opens: what one of the pack's tools answered,
//! drawn. A tool that answers with a view (`structuredContent` carrying
//! `"narsil.view": 1`) is drawn as a table whose rows can open further calls
//! to the same server; any other answer is shown as its text. Opening a row
//! goes a page deeper, and esc comes back up.
//!
//! The view a tool gives:
//!
//! ```json
//! {"narsil.view": 1, "title": "Environments · stg", "subtitle": "envir-stg",
//!  "columns": ["Name", "Type", "Pools"],
//!  "rows": [{"cells": ["byom-shared", "production", "osl1-a, osl1-b"], "status": "ok",
//!            "open": {"tool": "get_environment", "input": {"stage": "stg", "id": "env-1"}}}],
//!  "notes": ["2 pools are not ready"]}
//! ```
//!
//! `status` is `ok`, `warn`, `bad`, `off` or `busy`, and marks the row.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

/// A call to make: which tool of which server, with what.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub server: String,
    pub tool: String,
    pub input: Value,
}

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Make this call, and give its answer to the page with this id.
    Call { id: u64, call: Call },
}

#[derive(Debug)]
struct Row {
    cells: Vec<String>,
    status: String,
    open: Option<Call>,
}

#[derive(Debug)]
enum Body {
    Waiting,
    /// Why there is nothing to show, and whose word that is: the tool's own (`answered`,
    /// it was reached and said no) or narsil's (the call could not be made).
    Failed { why: String, answered: bool },
    Table { subtitle: String, columns: Vec<String>, rows: Vec<Row>, notes: Vec<String> },
    Text(Vec<String>),
}

#[derive(Debug)]
struct Page {
    id: u64,
    call: Call,
    title: String,
    body: Body,
    /// The selected row, among those the filter lets through; or the first line shown, for text.
    sel: usize,
}

/// The windows opened so far, to tell them apart.
static WINDOWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct PackView {
    /// Which window this is. Every window numbers its pages from 1, so an answer is for a
    /// page of a window: one still on its way when the window closed is not for the page
    /// of the same number in the window opened after it.
    pub window: u64,
    pages: Vec<Page>,
    /// The text rows are filtered by, and whether it is being typed.
    filter: String,
    typing: bool,
    next: u64,
}

impl PackView {
    /// The window for a command, and the call that fills it.
    pub fn new(title: String, call: Call) -> (PackView, Act) {
        let window = WINDOWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut view = PackView { window, pages: Vec::new(), filter: String::new(), typing: false, next: 1 };
        let act = view.push(title, call);
        (view, act)
    }

    fn push(&mut self, title: String, call: Call) -> Act {
        let id = self.next;
        self.next += 1;
        self.pages.push(Page { id, call: call.clone(), title, body: Body::Waiting, sel: 0 });
        self.filter.clear();
        self.typing = false;
        Act::Call { id, call }
    }

    fn page(&self) -> &Page {
        self.pages.last().expect("a pack window always has a page")
    }

    fn page_mut(&mut self) -> &mut Page {
        self.pages.last_mut().expect("a pack window always has a page")
    }

    /// The daemon's answer to the call for page `id`: `{text, is_error, structured}`,
    /// or why the call could not be made. An answer for a page since left is dropped.
    pub fn got(&mut self, id: u64, result: Result<Value, String>) {
        let Some(page) = self.pages.iter_mut().find(|p| p.id == id) else { return };
        page.body = match result {
            Err(why) => Body::Failed { why, answered: false },
            Ok(v) if v["is_error"].as_bool() == Some(true) => {
                Body::Failed { why: v["text"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("it failed, and did not say why").trim().to_string(), answered: true }
            }
            Ok(v) => match v.get("structured").filter(|s| s.get("narsil.view").is_some()) {
                Some(view) => {
                    if let Some(t) = view["title"].as_str().filter(|t| !t.is_empty()) {
                        page.title = t.to_string();
                    }
                    table(view, &page.call.server)
                }
                None => {
                    let text = match v["text"].as_str() {
                        Some(t) if !t.trim().is_empty() => t.to_string(),
                        _ => v.get("structured").filter(|s| !s.is_null()).map(|s| serde_json::to_string_pretty(s).unwrap_or_default()).unwrap_or_default(),
                    };
                    Body::Text(text.lines().map(str::to_string).collect())
                }
            },
        };
        // What came may be shorter than what was there: the selection, or for text the first
        // line shown, stays inside it.
        let rows = self.shown().len();
        let page = self.page_mut();
        match &page.body {
            Body::Table { .. } => page.sel = page.sel.min(rows.saturating_sub(1)),
            Body::Text(text) => page.sel = page.sel.min(text.len().saturating_sub(1)),
            Body::Waiting | Body::Failed { .. } => {}
        }
    }

    /// The rows the filter lets through, by their place in the page's rows.
    fn shown(&self) -> Vec<usize> {
        let Body::Table { rows, .. } = &self.page().body else { return Vec::new() };
        let want = self.filter.to_lowercase();
        rows.iter().enumerate().filter(|(_, r)| want.is_empty() || r.cells.iter().any(|c| c.to_lowercase().contains(&want))).map(|(i, _)| i).collect()
    }

    pub fn title(&self) -> String {
        let trail: Vec<&str> = self.pages.iter().map(|p| p.title.as_str()).collect();
        trail.join(" › ")
    }

    pub fn hint(&self) -> &'static str {
        if self.typing {
            return "type to filter · enter keep it · esc clear it";
        }
        let deep = self.pages.len() > 1;
        match (&self.page().body, deep) {
            (Body::Table { rows, .. }, false) if rows.iter().any(|r| r.open.is_some()) => "↑↓ · enter open · / filter · r refresh · esc close",
            (Body::Table { rows, .. }, true) if rows.iter().any(|r| r.open.is_some()) => "↑↓ · enter open · / filter · r refresh · esc back",
            (Body::Table { .. }, false) => "↑↓ · / filter · r refresh · esc close",
            (Body::Table { .. }, true) => "↑↓ · / filter · r refresh · esc back",
            (Body::Text(_), false) => "↑↓ scroll · r refresh · esc close",
            (Body::Text(_), true) => "↑↓ scroll · r refresh · esc back",
            (_, false) => "r refresh · esc close",
            (_, true) => "r refresh · esc back",
        }
    }

    /// The selected line, to be shown highlighted: a table's header is line 0.
    pub fn sel(&self) -> Option<usize> {
        match &self.page().body {
            Body::Table { .. } if !self.shown().is_empty() => Some(self.page().sel + 1 + self.lead()),
            _ => None,
        }
    }

    /// How many lines stand above a table's header.
    fn lead(&self) -> usize {
        match &self.page().body {
            Body::Table { subtitle, .. } if !subtitle.is_empty() => 2,
            _ => 0,
        }
    }

    pub fn lines(&self) -> Vec<String> {
        let page = self.page();
        let mut lines = Vec::new();
        match &page.body {
            Body::Waiting => lines.push(format!("… asking {} ({})", page.call.server, page.call.tool)),
            // The tool was reached and said no: its own words come first, as they are
            // what to act on (a mistyped name, a login that has run out).
            Body::Failed { why, answered: true } => {
                let mut said = why.lines();
                lines.push(format!("✕ {}", said.next().unwrap_or_default()));
                lines.extend(said.map(|l| format!("  {l}")));
                lines.push(String::new());
                lines.push(format!("~ said by {}, a tool of {}", page.call.tool, page.call.server));
            }
            // A daemon from before packs does not know the request at all.
            Body::Failed { why, answered: false } if why.contains("unknown variant") => {
                lines.push("✕ the daemon running is an older narsil than this one, from before packs".into());
                lines.push("  /daemonrestart starts the one that is installed now".into());
            }
            Body::Failed { why, answered: false } => {
                lines.push(format!("✕ {} could not be called on {}:", page.call.tool, page.call.server));
                lines.extend(why.lines().map(|l| format!("  {l}")));
            }
            Body::Text(text) if text.is_empty() => lines.push("(it answered with nothing)".into()),
            Body::Text(text) => lines.extend(text.iter().skip(page.sel).cloned()),
            Body::Table { subtitle, columns, rows, notes } => {
                if !subtitle.is_empty() {
                    lines.push(subtitle.clone());
                    lines.push(String::new());
                }
                let shown = self.shown();
                let n = columns.len().max(rows.iter().map(|r| r.cells.len()).max().unwrap_or(0));
                let widths: Vec<usize> = (0..n)
                    .map(|i| {
                        let head = columns.get(i).map_or(0, |c| c.chars().count());
                        shown.iter().map(|r| rows[*r].cells.get(i).map_or(0, |c| c.chars().count())).max().unwrap_or(0).max(head).min(48)
                    })
                    .collect();
                let line = |mark: &str, cells: &[String]| {
                    let mut out = format!("{mark} ");
                    for (i, w) in widths.iter().enumerate() {
                        let cell = cells.get(i).map_or("", String::as_str);
                        let cell: String = if cell.chars().count() > *w { format!("{}…", cell.chars().take(w - 1).collect::<String>()) } else { cell.to_string() };
                        if i + 1 == n {
                            out.push_str(&cell);
                        } else {
                            out.push_str(&format!("{cell:<w$}  "));
                        }
                    }
                    out.trim_end().to_string()
                };
                let heads: Vec<String> = columns.iter().map(|c| c.to_uppercase()).collect();
                lines.push(line(" ", &heads));
                for r in &shown {
                    lines.push(line(mark(&rows[*r].status), &rows[*r].cells));
                }
                let mut said = Vec::new();
                if rows.is_empty() {
                    said.push("nothing here".to_string());
                } else if shown.is_empty() {
                    said.push(format!("nothing has `{}` in it", self.filter));
                }
                if self.typing || !self.filter.is_empty() {
                    said.push(format!("/ {}{}  ({} of {})", self.filter, if self.typing { "▏" } else { "" }, shown.len(), rows.len()));
                }
                said.extend(notes.iter().cloned());
                if !said.is_empty() {
                    lines.push(String::new());
                    lines.extend(said);
                }
            }
        }
        lines
    }

    pub fn key(&mut self, key: KeyEvent) -> Act {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Act::Close;
        }
        if self.typing {
            match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.typing = false;
                }
                KeyCode::Enter => self.typing = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => self.filter.push(c),
                _ => {}
            }
            self.page_mut().sel = 0;
            return Act::Nothing;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left if self.pages.len() > 1 => {
                self.pages.pop();
                self.filter.clear();
                return Act::Nothing;
            }
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left | KeyCode::Char('q') => return Act::Close,
            _ => {}
        }
        let shown = self.shown();
        let lines = match &self.page().body {
            Body::Text(t) => t.len(),
            _ => shown.len(),
        };
        if key.code == KeyCode::Char('r') {
            // Asked again under a new number: the answer to the call before, if it is still
            // on its way, is not taken for this one's.
            let id = self.next;
            self.next += 1;
            let page = self.page_mut();
            page.body = Body::Waiting;
            page.id = id;
            return Act::Call { id, call: page.call.clone() };
        }
        let page = self.page_mut();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => page.sel = page.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => page.sel = (page.sel + 1).min(lines.saturating_sub(1)),
            KeyCode::PageUp => page.sel = page.sel.saturating_sub(10),
            KeyCode::PageDown => page.sel = (page.sel + 10).min(lines.saturating_sub(1)),
            KeyCode::Home | KeyCode::Char('g') => page.sel = 0,
            KeyCode::End | KeyCode::Char('G') => page.sel = lines.saturating_sub(1),
            KeyCode::Char('/') if matches!(page.body, Body::Table { .. }) => self.typing = true,
            KeyCode::Enter | KeyCode::Right => {
                let Body::Table { rows, .. } = &page.body else { return Act::Nothing };
                let Some(at) = shown.get(page.sel).copied() else { return Act::Nothing };
                let row = &rows[at];
                let Some(call) = row.open.clone() else { return Act::Nothing };
                let title = row.cells.first().cloned().unwrap_or_else(|| call.tool.clone());
                // Going deeper clears the filter, so the row is remembered by its place among
                // all the rows: coming back, it is the one selected.
                page.sel = at;
                return self.push(title, call);
            }
            _ => {}
        }
        Act::Nothing
    }
}

fn mark(status: &str) -> &'static str {
    match status {
        "ok" => "●",
        "warn" => "!",
        "bad" | "error" => "✕",
        "off" => "○",
        "busy" => "…",
        _ => " ",
    }
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// A view as a table. A row opens calls to the same server only: the server
/// that drew the page is the one that was trusted to.
fn table(view: &Value, server: &str) -> Body {
    let list = |k: &str| view[k].as_array().map(|a| a.iter().map(text).collect()).unwrap_or_default();
    let rows = view["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| Row {
            cells: r["cells"].as_array().map(|c| c.iter().map(text).collect()).unwrap_or_default(),
            status: r["status"].as_str().unwrap_or("").to_string(),
            open: r["open"]["tool"].as_str().map(|tool| Call {
                server: server.to_string(),
                tool: tool.to_string(),
                input: if r["open"]["input"].is_object() { r["open"]["input"].clone() } else { Value::Object(Default::default()) },
            }),
        })
        .collect();
    Body::Table { subtitle: view["subtitle"].as_str().unwrap_or("").to_string(), columns: list("columns"), rows, notes: list("notes") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn call(tool: &str) -> Call {
        Call { server: "acme-inv".into(), tool: tool.into(), input: json!({}) }
    }

    fn answered(view: Value) -> Value {
        json!({"text": "", "is_error": false, "structured": view})
    }

    fn sites() -> Value {
        answered(json!({
            "narsil.view": 1, "title": "Sites", "columns": ["Site", "Racks"],
            "rows": [
                {"cells": ["osl1", 12], "status": "ok", "open": {"tool": "site", "input": {"id": "osl1"}}},
                {"cells": ["glo1", 3], "status": "bad"},
            ],
            "notes": ["one site is down"],
        }))
    }

    #[test]
    fn a_view_is_drawn_as_a_table() {
        let (mut v, act) = PackView::new("/sites".into(), call("sites"));
        let Act::Call { id, call: c } = act else { panic!("{act:?}") };
        assert_eq!(c.tool, "sites");
        assert_eq!(v.lines(), vec!["… asking acme-inv (sites)"]);
        v.got(id, Ok(sites()));
        assert_eq!(v.title(), "Sites");
        assert_eq!(v.lines(), vec!["  SITE  RACKS", "● osl1  12", "✕ glo1  3", "", "one site is down"]);
        assert_eq!(v.sel(), Some(1), "the first row, under the header");
    }

    #[test]
    fn a_row_opens_a_page_deeper_and_esc_comes_back() {
        let (mut v, _) = PackView::new("/sites".into(), call("sites"));
        v.got(1, Ok(sites()));
        let act = v.key(key(KeyCode::Enter));
        assert_eq!(act, Act::Call { id: 2, call: Call { server: "acme-inv".into(), tool: "site".into(), input: json!({"id": "osl1"}) } });
        assert_eq!(v.title(), "Sites › osl1");
        v.got(2, Ok(json!({"text": "osl1: 12 racks\nall up", "is_error": false, "structured": null})));
        assert_eq!(v.lines(), vec!["osl1: 12 racks", "all up"]);
        v.got(1, Ok(sites()));
        assert_eq!(v.title(), "Sites › osl1", "an answer for the page behind leaves this one be");
        assert_eq!(v.key(key(KeyCode::Esc)), Act::Nothing);
        assert_eq!(v.title(), "Sites");
        v.key(key(KeyCode::Down));
        assert_eq!(v.key(key(KeyCode::Enter)), Act::Nothing, "a row with nothing to open");
        assert_eq!(v.key(key(KeyCode::Esc)), Act::Close);
    }

    #[test]
    fn the_filter_narrows_the_rows() {
        let (mut v, _) = PackView::new("/sites".into(), call("sites"));
        v.got(1, Ok(sites()));
        v.key(key(KeyCode::Char('/')));
        for c in "GLO".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        let lines = v.lines();
        assert_eq!(lines[1], "✕ glo1  3");
        assert!(lines.contains(&"/ GLO▏  (1 of 2)".to_string()), "{lines:?}");
        v.key(key(KeyCode::Enter));
        assert_eq!(v.key(key(KeyCode::Enter)), Act::Nothing, "glo1 opens nothing: the filter decides which row is selected");
    }

    #[test]
    fn a_failure_and_a_refresh() {
        let (mut v, _) = PackView::new("/sites".into(), call("sites"));
        v.got(1, Ok(json!({"text": "not signed in: run `acme login`", "is_error": true, "structured": null})));
        assert_eq!(v.lines(), vec!["✕ not signed in: run `acme login`", "", "~ said by sites, a tool of acme-inv"], "what the tool said, first");
        assert_eq!(v.key(key(KeyCode::Char('r'))), Act::Call { id: 2, call: call("sites") });
        v.got(1, Ok(sites()));
        assert_eq!(v.lines(), vec!["… asking acme-inv (sites)"], "an answer to the call before is not this one's");
        v.got(2, Err("no MCP server `acme-inv` is configured".into()));
        assert_eq!(v.lines(), vec!["✕ sites could not be called on acme-inv:", "  no MCP server `acme-inv` is configured"], "and what kept it from being asked");
        let Act::Call { id, .. } = v.key(key(KeyCode::Char('r'))) else { panic!() };
        v.got(id, Err("bad request: unknown variant `mcp_call`, expected one of `ping`, `status`".into()));
        assert!(v.lines()[0].contains("older narsil") && v.lines()[1].contains("/daemonrestart"), "a daemon from before packs: {:?}", v.lines());
        let Act::Call { id, .. } = v.key(key(KeyCode::Char('r'))) else { panic!() };
        v.got(id, Ok(json!({"text": "  ", "is_error": true, "structured": null})));
        assert_eq!(v.lines()[0], "✕ it failed, and did not say why");
    }

    #[test]
    fn text_that_comes_back_shorter_is_still_in_sight() {
        let long = (0..200).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let (mut v, _) = PackView::new("/log".into(), call("log"));
        v.got(1, Ok(json!({"text": long, "is_error": false, "structured": null})));
        for _ in 0..15 {
            v.key(key(KeyCode::PageDown));
        }
        assert_eq!(v.lines()[0], "line 150");
        let Act::Call { id, .. } = v.key(key(KeyCode::Char('r'))) else { panic!() };
        v.got(id, Ok(json!({"text": "one\ntwo\nthree", "is_error": false, "structured": null})));
        assert_eq!(v.lines(), vec!["three"], "the end of it, and not nothing");
    }

    #[test]
    fn coming_back_from_a_filtered_row_the_same_row_is_selected() {
        let (mut v, _) = PackView::new("/sites".into(), call("sites"));
        let mut both = sites();
        both["structured"]["rows"][1]["open"] = json!({"tool": "site", "input": {"id": "glo1"}});
        v.got(1, Ok(both));
        v.key(key(KeyCode::Char('/')));
        for c in "glo".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        v.key(key(KeyCode::Enter));
        let Act::Call { call: c, .. } = v.key(key(KeyCode::Enter)) else { panic!() };
        assert_eq!(c.input, json!({"id": "glo1"}));
        v.key(key(KeyCode::Esc));
        assert_eq!(v.sel(), Some(2), "glo1, the second row, with the filter gone");
        let Act::Call { call: c, .. } = v.key(key(KeyCode::Enter)) else { panic!() };
        assert_eq!(c.input, json!({"id": "glo1"}), "and enter opens it again");
    }

    #[test]
    fn every_window_is_another() {
        let (a, _) = PackView::new("/sites stg".into(), call("sites"));
        let (b, _) = PackView::new("/sites prod".into(), call("sites"));
        assert_ne!(a.window, b.window);
    }

    #[test]
    fn a_row_can_only_open_its_own_server() {
        let (mut v, _) = PackView::new("/x".into(), call("x"));
        v.got(1, Ok(answered(json!({"narsil.view": 1, "rows": [{"cells": ["a"], "open": {"tool": "t", "server": "elsewhere"}}]}))));
        let Act::Call { call, .. } = v.key(key(KeyCode::Enter)) else { panic!() };
        assert_eq!(call.server, "acme-inv");
    }
}
