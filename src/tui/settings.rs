//! The /config window: every setting in config.toml, with its help, changed in place,
//! put back to its default, and saved.
//!
//! The rows come from `render_config`, the one place that lists every setting in order with
//! its comments, so a setting added there shows up here. The values are kept as TOML and
//! checked by reading them back into a `Config` after every change, so what cannot be a
//! setting is refused when it is typed, not when the daemon next starts.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use toml::Value;

use crate::config::{render_config, Config};

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Write these settings (path, new value) to config.toml and have the daemon read them.
    Save(Vec<(Vec<String>, Value)>),
}

/// One setting: where it is, and the comment above it in config.toml.
#[derive(Clone, Debug)]
struct Row {
    path: Vec<String>,
    help: Vec<String>,
}

/// A key pressed once that needs pressing again.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Armed {
    ResetAll,
    Leave,
}

pub struct ConfigView {
    /// The row under the cursor, counted among the rows shown.
    pub sel: usize,
    rows: Vec<Row>,
    /// Indexes into `rows` of those the filter lets through.
    shown: Vec<usize>,
    /// The settings as saved, as they now stand in the window, and as narsil has them out of the box.
    saved: Value,
    work: Value,
    defaults: Value,
    /// The text being typed for the row under the cursor.
    pub typing: Option<String>,
    /// The filter, and whether it is being typed.
    find: String,
    finding: bool,
    armed: Option<Armed>,
    /// What the last key did or why it was refused.
    pub said: String,
}

/// Settings read when the TUI starts, not when the config is reloaded.
fn at_start(path: &[String]) -> bool {
    match path.first().map(String::as_str) {
        Some("keys") => true,
        Some("tui") => matches!(path.get(1).map(String::as_str), Some("mouse" | "show_thinking" | "kube_context")),
        _ => false,
    }
}

impl ConfigView {
    pub fn new(cfg: &Config) -> ConfigView {
        let saved = Value::try_from(cfg).unwrap_or_else(|_| Value::Table(Default::default()));
        let defaults = Value::try_from(Config::default()).unwrap_or_else(|_| Value::Table(Default::default()));
        let mut view = ConfigView {
            sel: 0,
            rows: rows_of(&render_config(cfg)),
            shown: Vec::new(),
            work: saved.clone(),
            saved,
            defaults,
            typing: None,
            find: String::new(),
            finding: false,
            armed: None,
            said: String::new(),
        };
        view.refilter(None);
        view
    }

    pub fn title(&self) -> String {
        let changed = self.changes().len();
        match changed {
            0 => "config".to_string(),
            1 => "config · 1 change not saved".to_string(),
            n => format!("config · {n} changes not saved"),
        }
    }

    pub fn hint(&self) -> String {
        if self.typing.is_some() {
            return "enter keep · esc leave it as it was".to_string();
        }
        if self.finding {
            return format!("find: {}▏ · enter done · esc clear", self.find);
        }
        let find = if self.find.is_empty() { "/ find".to_string() } else { format!("/ {}", self.find) };
        let change = match self.current().and_then(|row| get(&self.work, &row.path)) {
            Some(Value::Boolean(_)) => "enter switch",
            _ => "enter change",
        };
        format!("{change} · d default · D all defaults · u undo · s save · {find} · esc close")
    }

    fn current(&self) -> Option<&Row> {
        self.shown.get(self.sel).map(|&i| &self.rows[i])
    }

    /// The rows shown, one line each: `*` marks a change not yet saved.
    pub fn lines(&self) -> Vec<String> {
        let width = self.shown.iter().map(|&i| shown_path(&self.rows[i].path).chars().count()).max().unwrap_or(0).min(36);
        self.shown
            .iter()
            .enumerate()
            .map(|(n, &i)| {
                let row = &self.rows[i];
                let now = get(&self.work, &row.path);
                let mark = if now != get(&self.saved, &row.path) { "*" } else { " " };
                let value = match (&self.typing, now) {
                    (Some(text), _) if n == self.sel => format!("{text}▏"),
                    (_, Some(v)) => v.to_string(),
                    (_, None) => String::new(),
                };
                format!("{mark} {:<width$}  {value}", shown_path(&row.path))
            })
            .collect()
    }

    /// What is said under the rows about the one selected: its help, its default, and what the last key did.
    pub fn about(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self.current() {
            Some(row) => {
                out.push(shown_path(&row.path));
                out.extend(row.help.iter().map(|h| format!("  {h}")));
                let default = match get(&self.defaults, &row.path) {
                    Some(v) => format!("default: {v}"),
                    None => format!("no default: [{}] is a table of your own", shown_path(&row.path[..row.path.len().saturating_sub(1)])),
                };
                let saved = match (get(&self.saved, &row.path), get(&self.work, &row.path)) {
                    (Some(was), now) if Some(was) != now => format!(" · saved: {was}"),
                    _ => String::new(),
                };
                out.push(format!("{default}{saved}"));
                if at_start(&row.path) {
                    out.push("read when the TUI starts: a change here takes effect the next time you open narsil".to_string());
                }
            }
            None if self.find.is_empty() => out.push("no settings".to_string()),
            None => out.push(format!("no setting matches \"{}\"", self.find)),
        }
        if !self.said.is_empty() {
            out.push(String::new());
            out.push(self.said.clone());
        }
        out
    }

    /// The settings changed and not yet saved, with their new values.
    pub fn changes(&self) -> Vec<(Vec<String>, Value)> {
        self.rows
            .iter()
            .filter_map(|row| {
                let now = get(&self.work, &row.path)?;
                (Some(now) != get(&self.saved, &row.path)).then(|| (row.path.clone(), now.clone()))
            })
            .collect()
    }

    /// The owner saved what `Act::Save` carried: that is now what is saved.
    pub fn saved(&mut self) {
        self.saved = self.work.clone();
        self.armed = None;
        self.said = "saved to config.toml and read again".to_string();
    }

    pub fn key(&mut self, key: KeyEvent) -> Act {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let held = key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if key.code == KeyCode::Char('c') && ctrl {
            return Act::Close;
        }
        if self.typing.is_some() {
            return self.key_typing(key, held);
        }
        if self.finding {
            match key.code {
                KeyCode::Esc => {
                    self.find.clear();
                    self.finding = false;
                    let keep = self.current_path();
                    self.refilter(keep);
                }
                KeyCode::Enter => self.finding = false,
                KeyCode::Backspace => {
                    self.find.pop();
                    self.refilter(None);
                }
                KeyCode::Char(c) if !held => {
                    self.find.push(c);
                    self.refilter(None);
                }
                KeyCode::Up | KeyCode::Down => {
                    self.finding = false;
                    return self.key(key);
                }
                _ => {}
            }
            return Act::Nothing;
        }
        let armed = self.armed.take();
        if key.code == KeyCode::Char('s') && (ctrl || !held) {
            let changes = self.changes();
            if changes.is_empty() {
                self.said = "nothing to save: no setting has changed".to_string();
                return Act::Nothing;
            }
            return Act::Save(changes);
        }
        let last = self.shown.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') if !held => {
                if !self.find.is_empty() && key.code == KeyCode::Esc {
                    self.find.clear();
                    let keep = self.current_path();
                    self.refilter(keep);
                    return Act::Nothing;
                }
                let changed = self.changes().len();
                if changed == 0 || armed == Some(Armed::Leave) {
                    return Act::Close;
                }
                self.armed = Some(Armed::Leave);
                self.said = format!("{changed} not saved: s saves them, {} again leaves without saving", if key.code == KeyCode::Esc { "esc" } else { "q" });
            }
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1).min(last),
            KeyCode::PageUp => self.sel = self.sel.saturating_sub(10),
            KeyCode::PageDown => self.sel = (self.sel + 10).min(last),
            KeyCode::Home | KeyCode::Char('g') => self.sel = 0,
            KeyCode::End | KeyCode::Char('G') => self.sel = last,
            KeyCode::Char('/') => {
                self.finding = true;
                self.said.clear();
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let Some(row) = self.current().cloned() else { return Act::Nothing };
                self.said.clear();
                match get(&self.work, &row.path) {
                    Some(Value::Boolean(on)) => {
                        let flip = Value::Boolean(!on);
                        self.put(&row.path, flip);
                    }
                    Some(v) => self.typing = Some(as_typed(v)),
                    None => {}
                }
            }
            KeyCode::Char('d') => {
                let Some(row) = self.current().cloned() else { return Act::Nothing };
                match get(&self.defaults, &row.path).cloned() {
                    Some(default) if Some(&default) == get(&self.work, &row.path) => self.said = "already the default".to_string(),
                    Some(default) => {
                        if self.put(&row.path, default) {
                            self.said = format!("{} is back to its default (not saved yet)", shown_path(&row.path));
                        }
                    }
                    None => self.said = "this one has no default: it is in a table of your own".to_string(),
                }
            }
            KeyCode::Char('D') => {
                if armed != Some(Armed::ResetAll) {
                    self.armed = Some(Armed::ResetAll);
                    self.said = "D again puts every setting back to its default, except the model, providers, MCP servers and SSH hosts (not saved until s)".to_string();
                    return Act::Nothing;
                }
                self.reset_all();
            }
            KeyCode::Char('u') => {
                let Some(row) = self.current().cloned() else { return Act::Nothing };
                match get(&self.saved, &row.path).cloned() {
                    Some(was) if Some(&was) != get(&self.work, &row.path) => {
                        self.put(&row.path, was);
                        self.said = format!("{} is as saved", shown_path(&row.path));
                    }
                    _ => self.said = "no change to undo here (U undoes every change)".to_string(),
                }
            }
            KeyCode::Char('U') => {
                let keep = self.current_path();
                self.work = self.saved.clone();
                self.rebuild(keep);
                self.said = "every change undone: the settings are as saved".to_string();
            }
            _ => {}
        }
        Act::Nothing
    }

    fn key_typing(&mut self, key: KeyEvent, held: bool) -> Act {
        let Some(text) = &mut self.typing else { return Act::Nothing };
        match key.code {
            KeyCode::Esc => {
                self.typing = None;
                self.said.clear();
            }
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Char(c) if !held => text.push(c),
            KeyCode::Enter => {
                let text = text.clone();
                let Some(row) = self.current().cloned() else { return Act::Nothing };
                let Some(now) = get(&self.work, &row.path) else { return Act::Nothing };
                match typed(now, &text) {
                    Ok(value) => {
                        self.said.clear();
                        if self.put(&row.path, value) {
                            self.typing = None;
                        }
                    }
                    Err(why) => self.said = why,
                }
            }
            _ => {}
        }
        Act::Nothing
    }

    fn current_path(&self) -> Option<Vec<String>> {
        self.current().map(|row| row.path.clone())
    }

    /// Set one setting, if the whole still reads as a config. Says why not when it does not.
    fn put(&mut self, path: &[String], value: Value) -> bool {
        let mut next = self.work.clone();
        set(&mut next, path, value);
        self.take(next, path.to_vec())
    }

    /// Every setting that has a default back to it, except the model, which has none worth having.
    fn reset_all(&mut self) {
        let mut next = self.work.clone();
        let mut count = 0;
        for row in &self.rows {
            if row.path == ["model", "default"] {
                continue;
            }
            if let Some(default) = get(&self.defaults, &row.path) {
                if get(&next, &row.path) != Some(default) {
                    set(&mut next, &row.path, default.clone());
                    count += 1;
                }
            }
        }
        let keep = self.current_path().unwrap_or_default();
        if self.take(next, keep) {
            self.said = match count {
                0 => "every setting is already at its default".to_string(),
                n => format!("{n} settings back to their defaults (model.default, providers, MCP servers and SSH hosts kept); s saves"),
            };
        }
    }

    /// Make `next` the settings in the window if it reads as a config.
    fn take(&mut self, next: Value, keep: Vec<String>) -> bool {
        match next.try_into::<Config>() {
            Ok(cfg) => {
                // Read back as the daemon will see it, so a row shows what will be saved.
                match Value::try_from(&cfg) {
                    Ok(work) => self.work = work,
                    Err(e) => {
                        self.said = format!("not kept: {}", first_line(&e.to_string()));
                        return false;
                    }
                }
                self.rows = rows_of(&render_config(&cfg));
                self.refilter(Some(keep));
                true
            }
            Err(e) => {
                self.said = format!("not kept: {}", first_line(&e.to_string()));
                false
            }
        }
    }

    fn rebuild(&mut self, keep: Option<Vec<String>>) {
        if let Ok(cfg) = self.work.clone().try_into::<Config>() {
            self.rows = rows_of(&render_config(&cfg));
        }
        self.refilter(keep);
    }

    /// Work out which rows the filter lets through, and keep the cursor on `keep` if it is one of them.
    fn refilter(&mut self, keep: Option<Vec<String>>) {
        let find = self.find.to_lowercase();
        self.shown = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                find.is_empty()
                    || shown_path(&row.path).to_lowercase().contains(&find)
                    || row.help.iter().any(|h| h.to_lowercase().contains(&find))
            })
            .map(|(i, _)| i)
            .collect();
        match keep.and_then(|path| self.shown.iter().position(|&i| self.rows[i].path == path)) {
            Some(at) => self.sel = at,
            None if keep_none_resets(&self.find) => self.sel = 0,
            None => {}
        }
        self.sel = self.sel.min(self.shown.len().saturating_sub(1));
    }
}

/// With a filter typed, the cursor starts at the first match.
fn keep_none_resets(find: &str) -> bool {
    !find.is_empty()
}

/// The settings in `render_config`'s text, in its order, each with the comment lines just above it.
fn rows_of(text: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut section: Vec<String> = Vec::new();
    let mut help: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            help.clear();
        } else if let Some(comment) = line.strip_prefix('#') {
            help.push(comment.trim().to_string());
        } else if line.starts_with('[') {
            help.clear();
            section.clear();
            // A header is parsed as TOML, so a quoted name ("my provider") comes out whole.
            if let Ok(table) = toml::from_str::<toml::Table>(&format!("{line}\n")) {
                let mut at = &table;
                while let Some((key, inner)) = at.iter().next() {
                    section.push(key.clone());
                    match inner {
                        Value::Table(inner) => at = inner,
                        _ => break,
                    }
                }
            }
        } else if let Ok(table) = toml::from_str::<toml::Table>(&format!("{line}\n")) {
            if let Some(key) = table.keys().next() {
                let mut path = section.clone();
                path.push(key.clone());
                rows.push(Row { path, help: std::mem::take(&mut help) });
            }
        }
    }
    rows
}

fn get<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(value, |at, key| at.as_table()?.get(key))
}

fn set(value: &mut Value, path: &[String], new: Value) {
    let Some((last, parents)) = path.split_last() else { return };
    let mut at = value;
    for key in parents {
        let Some(table) = at.as_table_mut() else { return };
        at = table.entry(key.clone()).or_insert_with(|| Value::Table(Default::default()));
    }
    if let Some(table) = at.as_table_mut() {
        table.insert(last.clone(), new);
    }
}

/// `cfg` with these settings changed, or why they cannot be. Saving applies the window's
/// changes to config.toml as it is read at that moment, so what was changed elsewhere since
/// the window opened (a /theme, a /vault) is kept.
pub fn apply(cfg: &Config, changes: &[(Vec<String>, Value)]) -> Result<Config, String> {
    let mut value = Value::try_from(cfg).map_err(|e| e.to_string())?;
    for (path, new) in changes {
        set(&mut value, path, new.clone());
    }
    let mut made = value.try_into::<Config>().map_err(|e| first_line(e.message()))?;
    // Which pack a server came from is not among the settings, so it does not survive being
    // read back from them. Without it the server would be written to config.toml as the
    // user's own, and the pack, finding its name taken, would go out of use.
    for (name, server) in &mut made.mcp.servers {
        if let Some(was) = cfg.mcp.servers.get(name) {
            server.pack = was.pack.clone();
        }
    }
    Ok(made)
}

/// One setting as a window that is not this one shows it: the desktop's.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub struct Setting {
    pub path: Vec<String>,
    /// The path as it is written in TOML.
    pub name: String,
    pub help: Vec<String>,
    /// "switch", "number", "list", "table" or "text".
    pub kind: &'static str,
    /// The value as it is offered for typing.
    pub value: String,
    /// The value narsil has out of the box, the same way; None for a table of the user's own.
    pub default: Option<String>,
    /// Read when narsil starts, not when the config is read again.
    pub at_start: bool,
}

/// Every setting of `cfg`, in the order config.toml writes them.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub fn listing(cfg: &Config) -> Vec<Setting> {
    let now = Value::try_from(cfg).unwrap_or_else(|_| Value::Table(Default::default()));
    let defaults = Value::try_from(Config::default()).unwrap_or_else(|_| Value::Table(Default::default()));
    rows_of(&render_config(cfg))
        .into_iter()
        .filter_map(|row| {
            let value = get(&now, &row.path)?;
            let kind = match value {
                Value::Boolean(_) => "switch",
                Value::Integer(_) | Value::Float(_) => "number",
                Value::Array(_) => "list",
                Value::Table(_) => "table",
                _ => "text",
            };
            Some(Setting {
                name: shown_path(&row.path),
                kind,
                value: as_typed(value),
                default: get(&defaults, &row.path).map(as_typed),
                at_start: at_start(&row.path),
                help: row.help,
                path: row.path,
            })
        })
        .collect()
}

/// `cfg` with the setting at `path` made what was typed, read as the kind of value it
/// holds; or, with nothing typed (None), put back to what narsil has out of the box.
#[cfg_attr(not(feature = "desktop"), allow(dead_code))]
pub fn changed(cfg: &Config, path: &[String], text: Option<&str>) -> Result<Config, String> {
    let now = Value::try_from(cfg).map_err(|e| e.to_string())?;
    let new = match text {
        Some(text) => typed(get(&now, path).ok_or("there is no such setting")?, text)?,
        None => {
            let defaults = Value::try_from(Config::default()).map_err(|e| e.to_string())?;
            get(&defaults, path).cloned().ok_or("it has no default: it is a table of your own")?
        }
    };
    apply(cfg, &[(path.to_vec(), new)])
}

/// A path as it is written in TOML: plain names bare, others quoted.
fn shown_path(path: &[String]) -> String {
    path.iter()
        .map(|key| {
            if !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                key.clone()
            } else {
                Value::String(key.clone()).to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// A value as it is offered for typing: text without its quotes, a list of plain words as words and commas.
fn as_typed(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let words: Option<Vec<&str>> = items.iter().map(|v| v.as_str().filter(|s| !s.contains(',') && s.trim() == *s)).collect();
            match words {
                Some(words) => words.join(", "),
                None => value.to_string(),
            }
        }
        other => other.to_string(),
    }
}

/// What was typed, read as the kind of value the setting holds.
fn typed(now: &Value, text: &str) -> Result<Value, String> {
    let as_toml = |text: &str| -> Result<Value, String> {
        toml::from_str::<toml::Table>(&format!("v = {text}\n"))
            .map_err(|e| format!("not valid TOML: {}", first_line(e.message())))
            .and_then(|mut t| t.remove("v").ok_or_else(|| "not valid TOML".to_string()))
    };
    match now {
        Value::String(_) => Ok(Value::String(text.to_string())),
        Value::Integer(_) => text.trim().parse::<i64>().map(Value::Integer).map_err(|_| format!("\"{}\" is not a whole number", text.trim())),
        Value::Float(_) => text.trim().parse::<f64>().map(Value::Float).map_err(|_| format!("\"{}\" is not a number", text.trim())),
        Value::Boolean(_) => match text.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" => Ok(Value::Boolean(true)),
            "false" | "no" | "off" => Ok(Value::Boolean(false)),
            other => Err(format!("\"{other}\" is not true or false")),
        },
        Value::Array(_) if text.trim_start().starts_with('[') => match as_toml(text)? {
            v @ Value::Array(_) => Ok(v),
            _ => Err("a list is wanted, such as [\"a\", \"b\"]".to_string()),
        },
        Value::Array(_) => Ok(Value::Array(text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| Value::String(s.to_string())).collect())),
        Value::Table(_) => match as_toml(if text.trim().is_empty() { "{}" } else { text })? {
            v @ Value::Table(_) => Ok(v),
            _ => Err("a table is wanted, such as { NAME = \"value\" }".to_string()),
        },
        Value::Datetime(_) => as_toml(text),
    }
}

fn first_line(text: &str) -> String {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(view: &mut ConfigView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_in(view: &mut ConfigView, text: &str) {
        while view.typing.as_ref().is_some_and(|t| !t.is_empty()) {
            press(view, KeyCode::Backspace);
        }
        for c in text.chars() {
            press(view, KeyCode::Char(c));
        }
    }

    fn go(view: &mut ConfigView, path: &str) {
        view.sel = view.shown.iter().position(|&i| shown_path(&view.rows[i].path) == path).unwrap_or_else(|| panic!("no row {path}"));
    }

    fn view() -> ConfigView {
        let mut cfg = Config::default();
        cfg.model.default = "claude/claude-opus".into();
        cfg.providers.insert("claude".into(), crate::config::ProviderConfig { kind: "anthropic".into(), ..Default::default() });
        ConfigView::new(&cfg)
    }

    fn now(view: &ConfigView, path: &str) -> Value {
        let row = view.rows.iter().find(|r| shown_path(&r.path) == path).unwrap();
        get(&view.work, &row.path).unwrap().clone()
    }

    #[test]
    fn every_setting_render_config_writes_is_a_row_in_its_order_with_its_help() {
        let v = view();
        let paths: Vec<String> = v.rows.iter().map(|r| shown_path(&r.path)).collect();
        assert_eq!(paths[0], "model.default");
        assert!(paths.contains(&"providers.claude.kind".to_string()));
        assert!(paths.contains(&"tui.theme".to_string()));
        assert_eq!(paths.last().map(String::as_str), Some("keys.goto_tab_with"));
        // Every row has a value, and the help is the comment just above it.
        assert!(v.rows.iter().all(|r| get(&v.work, &r.path).is_some()), "a row without a value");
        let theme = v.rows.iter().find(|r| shown_path(&r.path) == "tui.theme").unwrap();
        assert!(theme.help[0].starts_with("The colour theme"));
        assert_eq!(v.lines().len(), v.rows.len());
    }

    #[test]
    fn a_packs_server_is_still_the_packs_after_a_setting_is_changed() {
        let mut cfg = Config::default();
        cfg.mcp.servers.insert("acme-inv".into(), crate::config::McpServerConfig { pack: "acme".into(), command: "python3".into(), ..Default::default() });
        let made = apply(&cfg, &[(vec!["tui".into(), "mouse".into()], Value::Boolean(false))]).unwrap();
        assert_eq!(made.mcp.servers["acme-inv"].pack, "acme");
        assert!(!render_config(&made).contains("acme-inv"), "a pack's server is not written to config.toml");
        let back = changed(&cfg, &["tui".to_string(), "mouse".to_string()], None).unwrap();
        assert_eq!(back.mcp.servers["acme-inv"].pack, "acme");
    }

    #[test]
    fn a_switch_flips_and_a_change_is_marked_until_saved() {
        let mut v = view();
        go(&mut v, "tui.mouse");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert_eq!(now(&v, "tui.mouse"), Value::Boolean(false));
        assert!(v.lines()[v.sel].starts_with('*'));
        assert!(v.about().iter().any(|l| l.contains("next time you open narsil")));
        assert_eq!(v.title(), "config · 1 change not saved");
        match press(&mut v, KeyCode::Char('s')) {
            Act::Save(changes) => assert_eq!(changes, vec![(vec!["tui".to_string(), "mouse".to_string()], Value::Boolean(false))]),
            other => panic!("{other:?}"),
        }
        v.saved();
        assert!(v.changes().is_empty() && !v.lines()[v.sel].starts_with('*'));
        assert_eq!(press(&mut v, KeyCode::Char('s')), Act::Nothing);
        assert!(v.said.contains("nothing to save"));
    }

    #[test]
    fn text_and_numbers_are_typed_and_what_cannot_be_one_is_refused() {
        let mut v = view();
        go(&mut v, "tui.theme");
        press(&mut v, KeyCode::Enter);
        assert_eq!(v.typing.as_deref(), Some("terminal"));
        // Letters are text while typing, not keys of the window.
        type_in(&mut v, "dracula");
        press(&mut v, KeyCode::Enter);
        assert!(v.typing.is_none());
        assert_eq!(now(&v, "tui.theme"), Value::String("dracula".into()));

        go(&mut v, "agents.max_parallel");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "lots");
        press(&mut v, KeyCode::Enter);
        assert!(v.typing.is_some() && v.said.contains("not a whole number"), "{}", v.said);
        // A number the setting cannot hold is refused by reading the config back.
        type_in(&mut v, "-3");
        press(&mut v, KeyCode::Enter);
        assert!(v.typing.is_some() && v.said.starts_with("not kept"), "{}", v.said);
        type_in(&mut v, "6");
        press(&mut v, KeyCode::Enter);
        assert_eq!(now(&v, "agents.max_parallel"), Value::Integer(6));

        go(&mut v, "goals.max_hours");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "2.5");
        press(&mut v, KeyCode::Enter);
        assert_eq!(now(&v, "goals.max_hours"), Value::Float(2.5));

        go(&mut v, "permissions.allow");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "ls, git status ,");
        press(&mut v, KeyCode::Enter);
        assert_eq!(now(&v, "permissions.allow"), Value::Array(vec![Value::String("ls".into()), Value::String("git status".into())]));

        go(&mut v, "shell.env");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "{ FOO = \"bar\" }");
        press(&mut v, KeyCode::Enter);
        assert_eq!(get(&now(&v, "shell.env"), &["FOO".to_string()]), Some(&Value::String("bar".into())));

        // Escape leaves it as it was.
        go(&mut v, "tui.theme");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "nord");
        press(&mut v, KeyCode::Esc);
        assert_eq!(now(&v, "tui.theme"), Value::String("dracula".into()));
    }

    #[test]
    fn a_setting_goes_back_to_its_default_or_to_what_was_saved() {
        let mut v = view();
        go(&mut v, "retry.max_attempts");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "9");
        press(&mut v, KeyCode::Enter);
        let default = get(&v.defaults, &["retry".to_string(), "max_attempts".to_string()]).unwrap().clone();
        assert!(v.about().iter().any(|l| l == &format!("default: {default} · saved: {default}")));
        press(&mut v, KeyCode::Char('d'));
        assert_eq!(now(&v, "retry.max_attempts"), default);
        assert!(v.changes().is_empty());

        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "9");
        press(&mut v, KeyCode::Enter);
        press(&mut v, KeyCode::Char('u'));
        assert!(v.changes().is_empty());

        // A provider's settings are the user's own: no default to go back to.
        go(&mut v, "providers.claude.base_url");
        press(&mut v, KeyCode::Char('d'));
        assert!(v.said.contains("no default"));
    }

    #[test]
    fn all_defaults_asks_twice_and_keeps_the_model_and_providers() {
        let mut v = view();
        go(&mut v, "tui.theme");
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "nord");
        press(&mut v, KeyCode::Enter);
        press(&mut v, KeyCode::Char('D'));
        assert_eq!(now(&v, "tui.theme"), Value::String("nord".into()));
        assert!(v.said.contains("D again"));
        // Another key in between disarms it.
        press(&mut v, KeyCode::Down);
        press(&mut v, KeyCode::Char('D'));
        assert_eq!(now(&v, "tui.theme"), Value::String("nord".into()));
        press(&mut v, KeyCode::Char('D'));
        assert_eq!(now(&v, "tui.theme"), Value::String("terminal".into()));
        assert_eq!(now(&v, "model.default"), Value::String("claude/claude-opus".into()));
        assert_eq!(now(&v, "providers.claude.kind"), Value::String("anthropic".into()));
        assert!(v.changes().is_empty());
    }

    #[test]
    fn find_narrows_the_rows_and_escape_brings_them_back() {
        let mut v = view();
        let all = v.lines().len();
        press(&mut v, KeyCode::Char('/'));
        for c in "theme".chars() {
            press(&mut v, KeyCode::Char(c));
        }
        assert!(v.lines().len() < all && v.lines().iter().any(|l| l.contains("tui.theme")));
        press(&mut v, KeyCode::Enter);
        assert!(v.hint().contains("/ theme"));
        // Escape clears the filter first and keeps the cursor on the row it was on.
        go(&mut v, "tui.theme");
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Nothing);
        assert_eq!(v.lines().len(), all);
        assert!(v.lines()[v.sel].contains("tui.theme"));
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
    }

    #[test]
    fn leaving_with_changes_not_saved_takes_a_second_escape() {
        let mut v = view();
        go(&mut v, "tui.mouse");
        press(&mut v, KeyCode::Char(' '));
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Nothing);
        assert!(v.said.contains("not saved"));
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
        assert_eq!(v.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), Act::Close);
    }
}
