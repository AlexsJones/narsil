//! Turning transcript items into styled, pre-wrapped terminal lines.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use unicode_width::UnicodeWidthStr;

use crate::store::AgentInfo;
use crate::tools::summarize_call;
use crate::util::{first_line, fmt_duration, now};

/// The colour and the mark of anything that touches the user's Obsidian vault.
pub const VAULT: Color = Color::Indexed(141);
pub const VAULT_MARK: &str = "◈";
/// The colour and the mark of a session at work on another machine, over SSH.
pub const REMOTE: Color = Color::Indexed(214);
pub const REMOTE_MARK: &str = crate::remote::MARK;
/// The colour of a shell command the user runs themselves, with `!`.
pub const SHELL: Color = Color::Green;
/// What marches across the tab of the input while a `!` command is being typed.
pub const SHELL_MARCH: [&str; 5] = ["›  ", "›› ", "›››", " ››", "  ›"];

/// The vault as configured and as resolved on disk (on macOS /var is
/// /private/var, and the vault may be a link); empty when there is none.
static VAULT_ROOT: std::sync::RwLock<(String, String)> = std::sync::RwLock::new((String::new(), String::new()));

/// Tell the renderer where the vault is (empty: there is none), so that file
/// tools and commands that reach into it are marked like the vault tools.
/// The resolved form is not found here: this is the thread that draws, and a vault on a
/// network drive out of reach never answers. `set_vault_real` gives it once it is known.
pub fn set_vault(root: &str) {
    let root = root.trim_end_matches('/').to_string();
    let mut roots = VAULT_ROOT.write().unwrap_or_else(|e| e.into_inner());
    if roots.0 != root {
        *roots = (root, String::new());
    }
}

/// The vault at `root` as resolved on disk, found off the thread that draws.
pub fn set_vault_real(root: &str, real: &str) {
    let (root, real) = (root.trim_end_matches('/'), real.trim_end_matches('/'));
    let mut roots = VAULT_ROOT.write().unwrap_or_else(|e| e.into_inner());
    if roots.0 == root {
        roots.1 = if real == root { String::new() } else { real.to_string() };
    }
}

/// Whether a tool call reads or writes the user's Obsidian vault, by either
/// form of its path.
fn touches_vault(name: &str, input: &Value, cwd: &str) -> bool {
    let roots = VAULT_ROOT.read().unwrap_or_else(|e| e.into_inner());
    crate::obsidian::call_reaches(&roots.0, name, input, cwd)
        || (!roots.1.is_empty() && crate::obsidian::call_reaches(&roots.1, name, input, cwd))
}

pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub enum Item {
    User { text: String },
    Assistant { text: String },
    Thinking { text: String },
    Tool {
        id: String,
        name: String,
        input: Value,
        output: Option<String>,
        is_error: bool,
        running: bool,
        /// For `spawn_agents`: the subagents this call created, as they stand now.
        agents: Vec<AgentInfo>,
    },
    Note { text: String },
    /// A shell command the user ran themselves, with `!`: where (the host, when
    /// it was on another machine), what it printed once it has ended, and
    /// whether the agent has been shown it.
    Shell { id: String, command: String, host: Option<String>, output: Option<String>, is_error: bool, seen: bool },
    /// What a request used, once it is done: `request` is the message that asked.
    Receipt { request: i64, text: String },
    Error { text: String },
    Divider { text: String },
}

/// An entry as last laid out: the width, whether tools were expanded, and what came of it.
type Cached = (usize, bool, Vec<Line<'static>>, Vec<CopyBox>, Vec<Mark>);

pub struct Entry {
    pub item: Item,
    /// The transcript message this item came from (0 for local notices).
    pub msg_id: i64,
    /// Rendered lines, their copy boxes and how each line came to be, valid for one
    /// (width, expanded) combination.
    cache: Option<Cached>,
}

impl Entry {
    #[cfg(test)]
    pub fn new(item: Item) -> Self {
        Entry { item, msg_id: 0, cache: None }
    }

    pub fn at(item: Item, msg_id: i64) -> Self {
        Entry { item, msg_id, cache: None }
    }

    pub fn touch(&mut self) {
        self.cache = None;
    }

    fn refresh(&mut self, width: usize, expanded: bool, spin: usize, cwd: &str) {
        let animated = match &self.item {
            Item::Tool { running, agents, .. } => *running || agents.iter().any(|a| a.state == "running"),
            Item::Shell { output, .. } => output.is_none(),
            _ => false,
        };
        let stale = !matches!(&self.cache, Some((w, e, ..)) if *w == width && *e == expanded);
        if stale || animated {
            let (lines, mut copies, marks) = match &self.item {
                Item::Assistant { text } => markdown_laid(text, width),
                _ => {
                    let (lines, marks) = render_marked(&self.item, width, expanded, spin, cwd);
                    (lines, Vec::new(), marks)
                }
            };
            // Every entry offers itself: a click on its first line's mark copies the whole
            // entry, unwrapped. The span is the two columns the mark occupies there.
            if let Some(text) = self.copyable_text(cwd) {
                copies.push(CopyBox { line: 0, col_start: 0, col_end: 2, text });
            }
            self.cache = Some((width, expanded, lines, copies, marks));
        }
    }

    /// What a click on this entry's mark copies: the entry's own text, as it stands, not
    /// as the screen wrapped it. Tool output is shown masked and relative to the working
    /// directory on screen; the copy is masked and made relative the same way, so what
    /// leaves the terminal is never more than what was on it. Nothing is offered while a
    /// call is running (there is nothing finished to copy) or for dividers.
    fn copyable_text(&self, cwd: &str) -> Option<String> {
        let masked = |s: &str| crate::secrets::kept(&relative_to(s, cwd));
        match &self.item {
            Item::User { text } | Item::Assistant { text } | Item::Thinking { text } | Item::Note { text } => {
                Some(text.trim_end().to_string())
            }
            Item::Tool { name, input, output, running, agents, .. } => {
                if *running || agents.iter().any(|a| a.state == "running") || output.is_none() {
                    return None;
                }
                let mut text = format!("{name} {}", serde_json::to_string(input).unwrap_or_default());
                if let Some(out) = output {
                    text.push('\n');
                    text.push_str(masked(out).trim_end());
                }
                Some(text)
            }
            Item::Receipt { text, .. } | Item::Error { text } => Some(text.clone()),
            // A `!` command is the same idea: nothing while it is still running, and once it
            // has ended the command and its full output, masked as the screen masks them.
            Item::Shell { command, host, output, .. } => {
                let out = output.as_ref()?;
                let place = host.as_ref().map(|h| format!(" @{h}")).unwrap_or_default();
                let mut text = format!("! {}{place}", crate::secrets::kept(command).trim_end());
                let body = crate::secrets::kept(out);
                let body = body.trim_end();
                if !body.is_empty() {
                    text.push('\n');
                    text.push_str(body);
                }
                Some(text)
            }
            Item::Divider { .. } => None,
        }
    }

    /// `cwd` is the session's working directory; paths under it are shown relative.
    /// The transcript draws through [`Entry::laid`], which also has the copy boxes.
    #[cfg(test)]
    pub fn lines(&mut self, width: usize, expanded: bool, spin: usize, cwd: &str) -> &[Line<'static>] {
        self.rendered(width, expanded, spin, cwd).0
    }

    /// The lines as [`Entry::lines`] gives them, and the `[Copy]` boxes on them (their
    /// `line` indexes the lines returned here).
    #[cfg(test)]
    pub fn rendered(&mut self, width: usize, expanded: bool, spin: usize, cwd: &str) -> (&[Line<'static>], &[CopyBox]) {
        let (lines, copies, _) = self.laid(width, expanded, spin, cwd);
        (lines, copies)
    }

    /// As [`Entry::rendered`], with a [`Mark`] for each line: what a selection dragged
    /// over the lines needs to copy the text and not the wrapping.
    pub fn laid(&mut self, width: usize, expanded: bool, spin: usize, cwd: &str) -> (&[Line<'static>], &[CopyBox], &[Mark]) {
        self.refresh(width, expanded, spin, cwd);
        let (_, _, lines, copies, marks) = self.cache.as_ref().expect("just rendered");
        (lines, copies, marks)
    }
}

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_marked(text, width).into_iter().map(|(piece, _)| piece).collect()
}

/// How a laid line came to be, for copying a selection as the text was written and not
/// as the window wrapped it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    /// The columns at the start of the line that are the window's own: an entry's mark,
    /// a code block's indent, the indent a wrapped line hangs under. Never copied.
    pub lead: u16,
    /// For a line that carries on the one above it after a wrap: what the wrap took out
    /// between the two, a space or two between words and nothing inside a long word.
    /// `None` for a line the text itself began.
    pub cont: Option<String>,
}

/// As [`wrap`], and for each piece after the first of its line, what was dropped between
/// it and the piece before.
fn wrap_marked(text: &str, width: usize) -> Vec<(String, Option<String>)> {
    let width = width.max(8);
    let mut out = Vec::new();
    for line in text.split('\n') {
        let line = line.replace('\t', "    ");
        if line.trim().is_empty() {
            out.push((String::new(), None));
            continue;
        }
        let mut at = 0;
        for (i, piece) in textwrap::wrap(&line, textwrap::Options::new(width).break_words(true)).into_iter().enumerate() {
            let found = line.get(at..).and_then(|rest| rest.find(piece.as_ref())).map(|n| at + n);
            let gap = match found {
                Some(start) if line[at..start].chars().all(char::is_whitespace) => {
                    let gap = line[at..start].to_string();
                    at = start + piece.len();
                    gap
                }
                // Not where it was expected: the wrap changed the piece. A space is the safe guess.
                _ => " ".to_string(),
            };
            out.push((piece.into_owned(), (i > 0).then_some(gap)));
        }
    }
    out
}

/// Bring `marks` up to `len` lines, the ones not spoken for being lines of their own.
fn pad_marks(marks: &mut Vec<Mark>, len: usize) {
    marks.resize(len, Mark::default());
}

/// Inline `code` and **bold**. State carries across the wrapped pieces of one source line.
fn inline(piece: &str, base: Style, bold: &mut bool, code: &mut bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let style = |bold: bool, code: bool| {
        if code {
            base.fg(Color::Cyan)
        } else if bold {
            base.add_modifier(Modifier::BOLD)
        } else {
            base
        }
    };
    let chars: Vec<char> = piece.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let toggle_code = c == '`';
        let toggle_bold = !*code && c == '*' && chars.get(i + 1) == Some(&'*');
        if toggle_code || toggle_bold {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), style(*bold, *code)));
            }
            if toggle_code {
                *code = !*code;
                i += 1;
            } else {
                *bold = !*bold;
                i += 2;
            }
            continue;
        }
        buf.push(c);
        i += 1;
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, style(*bold, *code)));
    }
    spans
}

/// The cells of a markdown table row, or None if the line is not one.
fn table_cells(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !t.starts_with('|') || t.len() < 3 {
        return None;
    }
    let inner = t.strip_prefix('|').unwrap_or(t);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    // Cell text is shown plain: emphasis and code markers would throw the columns off.
    Some(inner.split('|').map(|c| c.trim().replace("**", "").replace('`', "")).collect())
}

fn is_rule_row(cells: &[String]) -> bool {
    cells.iter().all(|c| c.contains('-') && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
}

/// A markdown table as aligned columns. Columns shrink, widest first, until
/// the table fits; cells that no longer fit on one line wrap inside their column.
fn table(rows: &[Vec<String>], width: usize) -> Vec<Line<'static>> {
    let has_header = rows.len() > 1 && is_rule_row(&rows[1]);
    let body: Vec<&Vec<String>> = rows.iter().filter(|r| !is_rule_row(r)).collect();
    let cols = body.iter().map(|r| r.len()).max().unwrap_or(0);
    if cols == 0 {
        return Vec::new();
    }
    let mut widths = vec![1usize; cols];
    for row in &body {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.width());
        }
    }
    let room = width.saturating_sub(3 * (cols - 1)).max(cols * 3);
    while widths.iter().sum::<usize>() > room {
        let widest = (0..cols).max_by_key(|i| widths[*i]).unwrap_or(0);
        if widths[widest] <= 3 {
            break;
        }
        widths[widest] -= 1;
    }
    let fit = |text: &str, w: usize| -> Vec<String> {
        textwrap::wrap(text, textwrap::Options::new(w.max(1)).break_words(true)).into_iter().map(|p| p.into_owned()).collect()
    };
    let mut lines = Vec::new();
    for (n, row) in body.iter().enumerate() {
        let style = if n == 0 && has_header { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() };
        let cells: Vec<Vec<String>> =
            (0..cols).map(|i| fit(row.get(i).map(String::as_str).unwrap_or(""), widths[i])).collect();
        let height = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
        for h in 0..height {
            let mut spans = Vec::new();
            for (i, cell) in cells.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(" │ ", dim()));
                }
                let piece = cell.get(h).map(String::as_str).unwrap_or("");
                let pad = if i + 1 < cols { widths[i].saturating_sub(piece.width()) } else { 0 };
                spans.push(Span::styled(format!("{piece}{}", " ".repeat(pad)), style));
            }
            lines.push(Line::from(spans));
        }
        if n == 0 && has_header {
            let rule = widths.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("─┼─");
            lines.push(Line::styled(rule, dim()));
        }
    }
    lines
}

/// For a list item ("- x", "* x", "12. x", possibly indented): the column
/// where its text starts. 0 for any other line.
fn list_indent(line: &str) -> usize {
    let lead = line.len() - line.trim_start().len();
    let rest = &line[lead..];
    let marker = if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        2
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        let after = &rest[digits..];
        if (1..=3).contains(&digits) && (after.starts_with(". ") || after.starts_with(") ")) { digits + 2 } else { 0 }
    };
    if marker == 0 { 0 } else { lead + marker }
}

/// The visible text of the clickable tag at the top of every fenced code block.
const COPY_TAG: &str = "[Copy]";

/// A clickable copy affordance on one fenced code block: the line it sits on
/// (an index into the same lines this came back with), the column span of
/// the tag itself, and the block's raw, unwrapped text to copy.
#[derive(Clone, Debug, PartialEq)]
pub struct CopyBox {
    pub line: usize,
    pub col_start: u16,
    pub col_end: u16,
    pub text: String,
}

fn copy_tag_style() -> Style {
    Style::new().fg(Color::Black).bg(Color::Cyan)
}

/// A light markdown rendering: headings, fenced code, tables, lists, inline code and bold.
pub fn markdown(text: &str, width: usize) -> Vec<Line<'static>> {
    markdown_with_copies(text, width).0
}

/// As [`markdown`], but also reports a `[Copy]` box for every fenced code block,
/// so a click on it can send the block's exact, unwrapped text to the clipboard.
pub fn markdown_with_copies(text: &str, width: usize) -> (Vec<Line<'static>>, Vec<CopyBox>) {
    let (lines, copies, _) = markdown_laid(text, width);
    (lines, copies)
}

/// As [`markdown_with_copies`], with a [`Mark`] for each line.
pub fn markdown_laid(text: &str, width: usize) -> (Vec<Line<'static>>, Vec<CopyBox>, Vec<Mark>) {
    let base = Style::new();
    let mut lines = Vec::new();
    let mut marks: Vec<Mark> = Vec::new();
    let mut copies: Vec<CopyBox> = Vec::new();
    let mut fenced = false;
    let mut rows: Vec<Vec<String>> = Vec::new();
    // While inside a fence: its header's CopyBox (text still being filled in) and the
    // index copies will live at once it's pushed, so it doesn't duplicate on close.
    let mut block: Option<CopyBox> = None;
    for raw in text.trim_end().split('\n') {
        let trimmed = raw.trim_start();
        match table_cells(raw).filter(|_| !fenced) {
            Some(cells) => {
                rows.push(cells);
                continue;
            }
            None if !rows.is_empty() => lines.extend(table(&std::mem::take(&mut rows), width)),
            None => {}
        }
        if trimmed.starts_with("```") {
            fenced = !fenced;
            if fenced {
                // Clip a long label so the tag stays on screen, where it can be clicked.
                let budget = width.saturating_sub(COPY_TAG.width() + 3);
                let label = trimmed.trim_start_matches('`').trim();
                let label = if budget == 0 { String::new() } else { clip(label, budget) };
                let prefix = if label.is_empty() { "  ".to_string() } else { format!("  {label} ") };
                let col_start = prefix.width() as u16;
                let tag = Span::styled(COPY_TAG, copy_tag_style());
                let col_end = col_start + tag.width() as u16;
                lines.push(Line::from(vec![Span::styled(prefix, dim()), tag]));
                block = Some(CopyBox { line: lines.len() - 1, col_start, col_end, text: String::new() });
            } else if let Some(copy) = block.take() {
                copies.push(copy);
            }
            continue;
        }
        if fenced {
            if let Some(copy) = &mut block {
                if !copy.text.is_empty() {
                    copy.text.push('\n');
                }
                copy.text.push_str(raw);
            }
            pad_marks(&mut marks, lines.len());
            for (piece, cont) in wrap_marked(raw, width.saturating_sub(2)) {
                lines.push(Line::styled(format!("  {piece}"), Style::new().fg(Color::Cyan)));
                marks.push(Mark { lead: 2, cont });
            }
            continue;
        }
        if trimmed.starts_with('#') {
            let title = trimmed.trim_start_matches('#').trim();
            pad_marks(&mut marks, lines.len());
            for (piece, cont) in wrap_marked(title, width) {
                lines.push(Line::styled(piece, Style::new().add_modifier(Modifier::BOLD).fg(Color::White)));
                marks.push(Mark { lead: 0, cont });
            }
            continue;
        }
        // List items wrap under their own text, not under the marker.
        let hang = Some(list_indent(raw)).filter(|h| *h <= width / 2).unwrap_or(0);
        let (marker, body) = raw.split_at(hang);
        let (mut bold, mut code) = (false, false);
        pad_marks(&mut marks, lines.len());
        for (i, (piece, cont)) in wrap_marked(body, width.saturating_sub(hang)).into_iter().enumerate() {
            let mut spans = inline(&piece, base, &mut bold, &mut code);
            if hang > 0 {
                spans.insert(0, Span::raw(if i == 0 { marker.replace('\t', " ") } else { " ".repeat(hang) }));
            }
            lines.push(Line::from(spans));
            // The first line keeps its list marker; the ones under it only hang there.
            marks.push(Mark { lead: if i == 0 { 0 } else { hang as u16 }, cont });
        }
    }
    if !rows.is_empty() {
        lines.extend(table(&rows, width));
    }
    // Text ended with an unclosed fence: still offer to copy what was seen.
    if let Some(copy) = block.take()
        && !copy.text.is_empty()
    {
        copies.push(copy);
    }
    pad_marks(&mut marks, lines.len());
    (lines, copies, marks)
}

/// Text under a mark: `first` before its first line and `rest` before the others. An
/// entry made of nothing else, so its marks start where `marks` does.
fn prefixed(text: &str, width: usize, first: &str, rest: &str, style: Style, marks: &mut Vec<Mark>) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(first.chars().count()).max(8);
    wrap_marked(text.trim_end(), inner)
        .into_iter()
        .enumerate()
        .map(|(i, (piece, cont))| {
            let lead = if i == 0 { first } else { rest };
            marks.push(Mark { lead: lead.width() as u16, cont });
            Line::styled(format!("{lead}{piece}"), style)
        })
        .collect()
}

/// Show paths under the working directory relative to it, and the directory
/// itself as ".", so long absolute paths do not crowd out what matters.
fn relative_to(text: &str, cwd: &str) -> String {
    let cwd = cwd.trim_end_matches('/');
    if cwd.len() < 2 || !text.contains(cwd) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(cwd) {
        out.push_str(&rest[..at]);
        let after = &rest[at + cwd.len()..];
        match after.chars().next() {
            // cwd/sub/file -> sub/file
            Some('/') if after[1..].chars().next().is_some_and(|c| !c.is_whitespace() && c != '/') => {
                rest = &after[1..];
            }
            // A longer name that merely starts the same way is a different path.
            Some(c) if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') => {
                out.push_str(cwd);
                rest = after;
            }
            _ => {
                out.push('.');
                rest = after.strip_prefix('/').unwrap_or(after);
            }
        }
    }
    out.push_str(rest);
    out
}

/// An entry's lines, and a [`Mark`] for each.
fn render_marked(item: &Item, width: usize, expanded: bool, spin: usize, cwd: &str) -> (Vec<Line<'static>>, Vec<Mark>) {
    let mut marks = Vec::new();
    let lines = render(item, width, expanded, spin, cwd, &mut marks);
    pad_marks(&mut marks, lines.len());
    (lines, marks)
}

fn render(item: &Item, width: usize, expanded: bool, spin: usize, cwd: &str, marks: &mut Vec<Mark>) -> Vec<Line<'static>> {
    let relative = |s: &str| relative_to(s, cwd);
    match item {
        Item::User { text } => prefixed(text, width, "› ", "  ", Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD), marks),
        Item::Assistant { text } => markdown(text, width),
        Item::Thinking { text } => {
            let body = if expanded { text.clone() } else { first_line(text, width.saturating_sub(6).max(20)) };
            prefixed(&body, width, "∴ ", "  ", dim().add_modifier(Modifier::ITALIC), marks)
        }
        // What narsil found in the vault for a request is shown as the vault's.
        Item::Note { text } if text.starts_with("Obsidian:") => prefixed(text, width, "◈ ", "  ", Style::new().fg(VAULT), marks),
        Item::Note { text } => prefixed(text, width, "· ", "  ", dim(), marks),
        Item::Shell { command, host, output, is_error, seen, .. } => {
            let (mark, mark_style) = match output {
                None => (SPINNER[spin % SPINNER.len()], Style::new().fg(Color::Yellow)),
                Some(_) if *is_error => ("✗", Style::new().fg(Color::Red)),
                Some(_) => ("●", Style::new().fg(SHELL)),
            };
            // Whose it is and where it ran: `!` as it was typed, and the host when it was not here.
            let place = host.as_ref().map(|h| format!("  {REMOTE_MARK} {h}")).unwrap_or_default();
            let room = width.saturating_sub(4 + place.chars().count()).max(10);
            let mut spans = vec![
                Span::styled(format!("{mark} "), mark_style),
                Span::styled("! ", Style::new().fg(SHELL).add_modifier(Modifier::BOLD)),
                Span::styled(first_line(&crate::secrets::kept(command), room), Style::new().add_modifier(Modifier::BOLD)),
            ];
            if !place.is_empty() {
                spans.push(Span::styled(place, Style::new().fg(REMOTE)));
            }
            let mut lines = vec![Line::from(spans)];
            if let Some(out) = output {
                let all = wrap_marked(crate::secrets::kept(out).trim_end(), width.saturating_sub(4));
                let limit = if expanded { 400 } else { 12 };
                let style = if *is_error { Style::new().fg(Color::Red) } else { Style::new() };
                pad_marks(marks, lines.len());
                for (i, (piece, cont)) in all.iter().take(limit).enumerate() {
                    lines.push(Line::styled(format!("{}{piece}", if i == 0 { "  ⎿ " } else { "    " }), style));
                    marks.push(Mark { lead: 4, cont: cont.clone() });
                }
                if all.len() > limit {
                    lines.push(Line::styled(format!("    … {} more lines (ctrl+o to expand)", all.len() - limit), dim()));
                }
                if !seen {
                    lines.push(Line::styled("    the agent has not been shown this", dim()));
                }
            }
            lines
        }
        Item::Receipt { text, .. } => prefixed(text, width, "∑ ", "  ", dim(), marks),
        Item::Error { text } => prefixed(text, width, "✗ ", "  ", Style::new().fg(Color::Red), marks),
        Item::Divider { text } => {
            let pad = width.saturating_sub(text.chars().count() + 2) / 2;
            vec![Line::styled(format!("{} {text} {}", "─".repeat(pad), "─".repeat(pad)), dim())]
        }
        Item::Tool { name, input, output, is_error, running, agents, .. } => {
            let (mark, mark_style) = if *running {
                (SPINNER[spin % SPINNER.len()], Style::new().fg(Color::Yellow))
            } else if *is_error {
                ("✗", Style::new().fg(Color::Red))
            } else if output.is_some() {
                ("●", Style::new().fg(Color::Green))
            } else {
                ("○", dim())
            };
            let roster = name == "spawn_agents" && !agents.is_empty();
            let mut lines = if roster {
                agent_block(agents, *running, *is_error, output.is_some(), width, spin)
            } else {
                // Anything that reaches into the user's Obsidian vault is marked as such.
                let vault = touches_vault(name, input, cwd);
                let used = 2 + name.chars().count() + 1 + if vault { 2 } else { 0 };
                // What is on screen can be seen over a shoulder or in a screenshot: credentials are masked here.
                let summary = first_line(&crate::secrets::kept(&relative(&summarize_call(name, input))), width.saturating_sub(used).max(10));
                let mut spans = vec![Span::styled(format!("{mark} "), mark_style)];
                let mut named = Style::new().add_modifier(Modifier::BOLD);
                if vault {
                    spans.push(Span::styled(format!("{VAULT_MARK} "), Style::new().fg(VAULT)));
                    named = named.fg(VAULT);
                }
                spans.extend([Span::styled(name.clone(), named), Span::raw(" "), Span::raw(summary)]);
                vec![Line::from(spans)]
            };
            // The agent rows already say how each one ended; the full reports are one keypress away.
            let show_output = output.is_some() && (!roster || expanded);
            if let (Some(out), true) = (output, show_output) {
                let all = wrap_marked(crate::secrets::kept(&relative(out)).trim_end(), width.saturating_sub(4));
                let limit = if expanded { 400 } else { 5 };
                let style = if *is_error { Style::new().fg(Color::Red) } else { dim() };
                pad_marks(marks, lines.len());
                for (i, (piece, cont)) in all.iter().take(limit).enumerate() {
                    lines.push(Line::styled(format!("{}{piece}", if i == 0 { "  ⎿ " } else { "    " }), style));
                    marks.push(Mark { lead: 4, cont: cont.clone() });
                }
                if all.len() > limit {
                    lines.push(Line::styled(format!("    … {} more lines (ctrl+o to expand)", all.len() - limit), dim()));
                }
            } else if roster && output.is_some() {
                lines.push(Line::styled("    ctrl+o shows the full reports", dim()));
            }
            lines
        }
    }
}

/// The glyph and colour for a subagent's state.
pub fn agent_mark(state: &str, spin: usize) -> (&'static str, Style) {
    match state {
        "running" => (SPINNER[spin % SPINNER.len()], Style::new().fg(Color::Yellow)),
        "done" => ("✓", Style::new().fg(Color::Green)),
        "failed" => ("✗", Style::new().fg(Color::Red)),
        "interrupted" => ("⏸", Style::new().fg(Color::Magenta)),
        _ => ("○", dim()),
    }
}

/// What a subagent is for, in a few words: its objective if it has one
/// (marked ◆), otherwise the start of its task.
pub fn agent_label(a: &AgentInfo) -> String {
    if a.objective.is_empty() { first_line(&a.task, 200) } else { format!("◆ {}", first_line(&a.objective, 200)) }
}

/// One line on where a subagent stands right now.
pub fn agent_status(a: &AgentInfo) -> String {
    match a.state.as_str() {
        "running" if a.activity.is_empty() => "thinking…".to_string(),
        "running" => a.activity.clone(),
        "queued" => "queued".to_string(),
        _ => a.summary.clone(),
    }
}

/// "3 agents · 2 running · 1 done"
pub fn agent_counts(agents: &[AgentInfo]) -> String {
    let mut parts = vec![format!("{} agent{}", agents.len(), if agents.len() == 1 { "" } else { "s" })];
    for state in ["running", "queued", "done", "failed", "interrupted"] {
        let n = agents.iter().filter(|a| a.state == state).count();
        if n > 0 {
            parts.push(format!("{n} {state}"));
        }
    }
    parts.join(" · ")
}

fn clip(text: &str, max: usize) -> String {
    if text.width() <= max {
        return text.to_string();
    }
    let mut out = String::new();
    for c in text.chars() {
        if out.width() + 2 > max {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

/// A `spawn_agents` call drawn as a live roster: one row per subagent with its
/// state, what it is for, how long it has run and how many tool calls it has
/// made, and beneath it what it is doing now or how it ended.
fn agent_block(agents: &[AgentInfo], running: bool, is_error: bool, finished: bool, width: usize, spin: usize) -> Vec<Line<'static>> {
    let active = running || agents.iter().any(|a| a.state == "running");
    let (mark, mark_style) = if active {
        (SPINNER[spin % SPINNER.len()], Style::new().fg(Color::Yellow))
    } else if is_error {
        ("✗", Style::new().fg(Color::Red))
    } else if finished {
        ("●", Style::new().fg(Color::Green))
    } else {
        ("○", dim())
    };
    let mut lines = vec![Line::from(vec![
        Span::styled(format!("{mark} "), mark_style),
        Span::styled("spawn_agents", Style::new().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(clip(&agent_counts(agents), width.saturating_sub(16).max(8)), dim()),
    ])];
    let name_w = agents.iter().map(|a| a.name.width()).max().unwrap_or(0).clamp(4, 16);
    let clock = now();
    for a in agents {
        let (m, m_style) = agent_mark(&a.state, spin);
        let name = clip(&a.name, name_w);
        let meta = match a.state.as_str() {
            "queued" => "queued".to_string(),
            _ if a.started_at == 0 && a.worked == 0 => String::new(),
            _ => format!("{} · {} call{}", fmt_duration(a.elapsed(clock)), a.calls, if a.calls == 1 { "" } else { "s" }),
        };
        // "  m name  label   meta"
        let fixed = 2 + 2 + name_w + 2;
        let meta_w = if width >= fixed + 16 + meta.width() + 2 { meta.width() } else { 0 };
        let label_room = width.saturating_sub(fixed + if meta_w > 0 { meta_w + 2 } else { 0 }).max(8);
        let label = clip(&agent_label(a), label_room);
        let linked = !a.objective.is_empty();
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(format!("{m} "), m_style),
            Span::styled(format!("{name}{}", " ".repeat(name_w - name.width().min(name_w) + 2)), Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
        ];
        let pad = label_room.saturating_sub(label.width());
        spans.push(Span::styled(label, if linked { Style::new().fg(Color::LightBlue) } else { Style::new() }));
        if meta_w > 0 {
            spans.push(Span::raw(" ".repeat(pad + 2)));
            spans.push(Span::styled(meta, dim()));
        }
        lines.push(Line::from(spans));
        let status = agent_status(a);
        if a.state != "queued" && !status.is_empty() {
            let style = if a.state == "failed" { Style::new().fg(Color::Red) } else { dim() };
            let indent = " ".repeat(fixed);
            lines.push(Line::styled(format!("{indent}{}", clip(&status, width.saturating_sub(fixed).max(8))), style));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text_of(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect()
    }

    #[test]
    fn what_touches_the_obsidian_vault_is_marked() {
        let tool = |name: &str, input: Value| {
            let mut e = Entry::new(Item::Tool {
                id: "t".into(),
                name: name.into(),
                input,
                output: Some("ok".into()),
                is_error: false,
                running: false,
                agents: Vec::new(),
            });
            let lines = e.lines(80, false, 0, "/home/me/proj");
            (text_of(lines)[0].clone(), lines[0].spans.iter().any(|s| s.style.fg == Some(VAULT)))
        };
        // The vault tools are the vault's wherever it is.
        let (line, purple) = tool("vault_search", json!({ "query": "heat pump" }));
        assert_eq!(line, "● ◈ vault_search heat pump");
        assert!(purple);
        let (line, purple) = tool("read_file", json!({ "path": "/home/me/Vault/Me.md" }));
        assert_eq!(line, "● read_file /home/me/Vault/Me.md");
        assert!(!purple, "with no vault known, a file is just a file");

        set_vault("/home/me/Vault/");
        let (line, purple) = tool("read_file", json!({ "path": "/home/me/Vault/Me.md" }));
        assert_eq!(line, "● ◈ read_file /home/me/Vault/Me.md");
        assert!(purple);
        assert!(tool("grep", json!({ "pattern": "x", "path": "../Vault/People" })).0.starts_with("● ◈ grep"), "a relative path is taken from the working directory");
        assert!(tool("bash", json!({ "command": "ls /home/me/Vault" })).1);
        assert!(!tool("read_file", json!({ "path": "/home/me/Vault2/Me.md" })).1, "a folder that only starts the same is not the vault");
        assert!(!tool("read_file", json!({ "path": "src/main.rs" })).1);
        assert!(!tool("memory_save", json!({ "title": "t", "body": "b" })).1, "narsil's own memory is not the user's notes");

        // A vault reached by a link is the vault by either name (on macOS
        // /var/folders is /private/var/folders, and tools see the latter).
        let base = std::env::temp_dir().join(format!("narsil-vault-link-test-{}", std::process::id()));
        std::fs::create_dir_all(base.join("real")).unwrap();
        let link = base.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(base.join("real"), &link).unwrap();
        set_vault(&link.to_string_lossy());
        set_vault_real(&link.to_string_lossy(), &std::fs::canonicalize(&link).unwrap().to_string_lossy());
        let real = std::fs::canonicalize(base.join("real")).unwrap().join("Me.md");
        assert!(tool("read_file", json!({ "path": real.to_string_lossy() })).1, "the resolved path is the vault too");
        assert!(tool("read_file", json!({ "path": link.join("Me.md").to_string_lossy() })).1);
        let _ = std::fs::remove_dir_all(&base);
        set_vault("");

        let mut note = Entry::new(Item::Note { text: "Obsidian: notes of the user's that may bear on this: Me.md".into() });
        let lines = note.lines(80, false, 0, "");
        assert!(text_of(lines)[0].starts_with("◈ Obsidian:") && lines[0].style.fg == Some(VAULT));
        // A command of the user's own: the mark it was typed with, and the host it ran on.
        let shell = |output: Option<&str>, is_error, seen| Item::Shell { id: "1".into(), command: "ls -la".into(), host: Some("forge".into()), output: output.map(str::to_string), is_error, seen };
        let mut ran = Entry::new(shell(Some("a.txt\nb.txt"), false, true));
        assert_eq!(text_of(ran.lines(80, false, 0, "")), ["● ! ls -la  ⇄ forge", "  ⎿ a.txt", "    b.txt"]);
        let mut failed = Entry::new(shell(Some("[exit code 1]"), true, false));
        assert_eq!(text_of(failed.lines(80, false, 0, "")), ["✗ ! ls -la  ⇄ forge", "  ⎿ [exit code 1]", "    the agent has not been shown this"]);
        let mut going = Entry::new(shell(None, false, true));
        assert_eq!(text_of(going.lines(80, false, 3, "")), [format!("{} ! ls -la  ⇄ forge", SPINNER[3])]);
        let mut plain = Entry::new(Item::Note { text: "Recalled from memory: x".into() });
        assert!(text_of(plain.lines(80, false, 0, ""))[0].starts_with("· "));
    }

    #[test]
    fn markdown_strips_markers_and_keeps_code_verbatim() {
        let md = "# Title\nSome **bold** and `code` text.\n```rust\nlet x = \"**not bold**\";\n```\ndone";
        let lines = text_of(&markdown(md, 60));
        assert_eq!(lines, vec!["Title", "Some bold and code text.", "  rust [Copy]", "  let x = \"**not bold**\";", "done"]);
    }

    #[test]
    fn code_blocks_get_a_copy_box_with_their_raw_text() {
        let md = "Run this:\n```sh\ncargo build \\\n  --release\n```\n\n```\n| not | a table |\n```\nafter";
        let (lines, copies) = markdown_with_copies(md, 60);
        assert_eq!(
            text_of(&lines),
            vec!["Run this:", "  sh [Copy]", "  cargo build \\", "    --release", "", "  [Copy]", "  | not | a table |", "after"]
        );
        // The tag sits right after the label, and its span is what a click must land on.
        let first = &copies[0];
        assert_eq!((first.line, first.col_start, first.col_end), (1, 5, 11));
        assert_eq!(first.text, "cargo build \\\n  --release");
        let second = &copies[1];
        assert_eq!((second.line, second.col_start, second.col_end), (5, 2, 8));
        assert_eq!(second.text, "| not | a table |");
        assert_eq!(copies.len(), 2);
    }

    #[test]
    fn unclosed_fence_still_offers_a_copy_box() {
        let (lines, copies) = markdown_with_copies("```py\nprint(1)", 40);
        assert_eq!(text_of(&lines), vec!["  py [Copy]", "  print(1)"]);
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].text, "print(1)");
    }

    #[test]
    fn long_fence_label_is_clipped_so_the_copy_tag_stays_in_the_pane() {
        let (lines, copies) = markdown_with_copies("```a-very-long-language-label-indeed\nx\n```", 20);
        assert_eq!(copies.len(), 1);
        let copy = &copies[0];
        assert!(copy.col_end <= 20, "tag ends at {} in a 20-wide pane", copy.col_end);
        assert_eq!(copy.col_end - copy.col_start, 6);
        let header: String = lines[copy.line].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(header.ends_with("[Copy]"), "header was {header:?}");
        assert_eq!(header.width() as u16, copy.col_end);
        // A pane too narrow for any label drops the label and keeps the bare tag (it still
        // overflows a 3-wide pane; that is the pane's problem, not a panic).
        let (tiny_lines, tiny) = markdown_with_copies("```rust\nx\n```", 3);
        assert_eq!(text_of(&tiny_lines)[0], "  [Copy]");
        assert_eq!((tiny[0].col_start, tiny[0].col_end), (2, 8));
    }

    #[test]
    fn markdown_tables_become_aligned_columns() {
        let md = "Results:\n| File | Lines | Longest |\n|---|---:|---|\n| `east.txt` | 64 | 97 |\n| **north.txt** | 37 | 99 |\ndone";
        assert_eq!(
            text_of(&markdown(md, 60)),
            vec![
                "Results:",
                "File      │ Lines │ Longest",
                "──────────┼───────┼────────",
                "east.txt  │ 64    │ 97",
                "north.txt │ 37    │ 99",
                "done",
            ]
        );
        // Too wide for the pane: the long column wraps inside its own width.
        let wide = "| Option | Notes |\n|---|---|\n| A | a rather long explanation that cannot fit on one line |";
        let lines = text_of(&markdown(wide, 30));
        assert!(lines.iter().all(|l| l.width() <= 30), "{lines:#?}");
        assert!(lines.len() > 3 && lines[2].starts_with("A      │ "), "{lines:#?}");
        assert!(lines[3].starts_with("       │ "), "{lines:#?}");
        // A pipe inside a code block is not a table (and an unlabeled block still gets its tag).
        assert_eq!(text_of(&markdown("```\n| not | a table |\n```", 40)), vec!["  [Copy]", "  | not | a table |"]);
    }

    #[test]
    fn every_entry_offers_itself_on_its_first_line() {
        let mut user = Entry::new(Item::User { text: "what is the status\nof serverless".into() });
        let (_, copies) = user.rendered(60, false, 0, "");
        assert_eq!(copies.len(), 1);
        assert_eq!((copies[0].line, copies[0].col_start, copies[0].col_end), (0, 0, 2));
        assert_eq!(copies[0].text, "what is the status\nof serverless");

        let mut note = Entry::new(Item::Note { text: "Recalled from memory: x\n".into() });
        let (_, copies) = note.rendered(60, false, 0, "");
        assert_eq!(copies[0].text, "Recalled from memory: x", "trailing blank trimmed");

        // A divider has nothing to say: no box, no click target.
        let mut divider = Entry::new(Item::Divider { text: "before".into() });
        let (_, copies) = divider.rendered(60, false, 0, "");
        assert!(copies.is_empty());
    }

    #[test]
    fn a_tool_entry_copies_its_call_and_full_output_masked() {
        let mut e = Entry::new(Item::Tool {
            id: "t".into(),
            name: "bash".into(),
            input: serde_json::json!({ "command": "seq 20" }),
            output: Some("line 1\nline 2".repeat(6)),
            is_error: false,
            running: false,
            agents: Vec::new(),
        });
        let (lines, copies) = e.rendered(60, false, 0, "");
        assert_eq!(copies.len(), 1, "the entry's own box, and no others");
        assert_eq!(copies[0].line, 0);
        let expected = format!("bash {{\"command\":\"seq 20\"}}\n{}", "line 1\nline 2".repeat(6));
        assert_eq!(copies[0].text, expected, "the copy holds the whole output, untruncated");
        assert!(lines.len() < 20, "while the screen still collapses it");

        // A `!` command still running offers nothing; once it has ended, the command and
        // the whole output, including where it ran.
        let mut shell = Entry::new(Item::Shell {
            id: "1".into(),
            command: "ls -la".into(),
            host: Some("forge".into()),
            output: None,
            is_error: false,
            seen: false,
        });
        assert!(shell.rendered(60, false, 0, "").1.is_empty());
        shell.item = Item::Shell {
            id: "1".into(),
            command: "ls -la".into(),
            host: Some("forge".into()),
            output: Some("file.rs\n".into()),
            is_error: false,
            seen: true,
        };
        shell.touch();
        assert_eq!(shell.rendered(60, false, 0, "").1[0].text, "! ls -la @forge\nfile.rs");

        // A running call has nothing finished to copy.
        let mut running = Entry::new(Item::Tool {
            id: "t".into(),
            name: "bash".into(),
            input: serde_json::json!({ "command": "seq 20" }),
            output: None,
            is_error: false,
            running: true,
            agents: Vec::new(),
        });
        let (_, copies) = running.rendered(60, false, 0, "");
        assert!(copies.is_empty());
    }

    #[test]
    fn long_tool_output_is_collapsed_until_expanded() {
        let out = (1..=20).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let mut e = Entry::new(Item::Tool {
            id: "t".into(),
            name: "bash".into(),
            input: serde_json::json!({ "command": "seq 20" }),
            output: Some(out),
            is_error: false,
            running: false,
            agents: Vec::new(),
        });
        let collapsed = text_of(e.lines(80, false, 0, ""));
        assert_eq!(collapsed.len(), 1 + 5 + 1);
        assert_eq!(collapsed[0], "● bash seq 20");
        assert!(collapsed[6].contains("15 more lines"));
        assert_eq!(e.lines(80, true, 0, "").len(), 21);
    }

    #[test]
    fn paths_under_the_working_directory_are_shown_relative() {
        let mut e = Entry::new(Item::Tool {
            id: "t".into(),
            name: "write_file".into(),
            input: serde_json::json!({ "path": "/home/me/proj/src/lib.rs", "content": "" }),
            output: Some("Created /home/me/proj/src/lib.rs (1 lines, 2 bytes)".into()),
            is_error: false,
            running: false,
            agents: Vec::new(),
        });
        let lines = text_of(e.lines(80, false, 0, "/home/me/proj"));
        assert_eq!(lines, vec!["● write_file src/lib.rs", "  ⎿ Created src/lib.rs (1 lines, 2 bytes)"]);
    }

    fn agent(name: &str, state: &str, objective: &str) -> AgentInfo {
        AgentInfo {
            id: format!("s-{name}"),
            parent: "p".into(),
            name: name.into(),
            task: format!("Do the {name} work across the whole tree and report back"),
            objective: objective.into(),
            spawn_call: "call".into(),
            state: state.into(),
            started_at: if state == "queued" { 0 } else { 100 },
            worked: if state == "done" || state == "failed" { 42 } else { 0 },
            calls: 6,
            ..Default::default()
        }
    }

    #[test]
    fn a_spawn_call_is_drawn_as_a_roster_of_its_agents() {
        let mut lexer = agent("lexer", "done", "Tokenizer passes the spec tests");
        lexer.summary = "Lexer done, 14 tests pass.".into();
        let mut docs = agent("docs", "running", "");
        docs.activity = "bash cargo doc".into();
        docs.started_at = now() - 5;
        let mut broken = agent("bench", "failed", "");
        broken.summary = "the model backend kept failing".into();
        let mut e = Entry::new(Item::Tool {
            id: "call".into(),
            name: "spawn_agents".into(),
            input: serde_json::json!({}),
            output: None,
            is_error: false,
            running: true,
            agents: vec![lexer, docs, broken, agent("later", "queued", "")],
        });
        let lines = text_of(e.lines(90, false, 0, ""));
        assert_eq!(lines[0], "⠋ spawn_agents  4 agents · 1 running · 1 queued · 1 done · 1 failed");
        // A linked agent is labelled with its objective, the others with their task.
        assert!(lines[1].starts_with("  ✓ lexer  ◆ Tokenizer passes the spec tests"), "{}", lines[1]);
        assert!(lines[1].ends_with("0:42 · 6 calls"), "{}", lines[1]);
        assert_eq!(lines[2].trim(), "Lexer done, 14 tests pass.");
        assert!(lines[3].starts_with("  ⠋ docs   Do the docs work"), "{}", lines[3]);
        assert_eq!(lines[4].trim(), "bash cargo doc");
        assert!(lines[5].starts_with("  ✗ bench  "), "{}", lines[5]);
        assert_eq!(lines[6].trim(), "the model backend kept failing");
        assert!(lines[7].starts_with("  ○ later  ") && lines[7].ends_with("queued"), "{}", lines[7]);
        assert_eq!(lines.len(), 8, "a queued agent has no second line");
        assert!(lines.iter().all(|l| l.width() <= 90), "{lines:#?}");
        // Narrow terminals drop the timing column rather than the label.
        let narrow = text_of(e.lines(34, false, 0, ""));
        assert!(narrow.iter().all(|l| l.width() <= 34), "{narrow:#?}");
        assert!(narrow[1].contains("◆ Tokenizer"));
    }

    #[test]
    fn a_finished_spawn_call_keeps_the_roster_and_folds_the_reports() {
        let mut a = agent("lexer", "done", "");
        a.summary = "All good.".into();
        let item = |output: &str, agents| Item::Tool {
            id: "call".into(),
            name: "spawn_agents".into(),
            input: serde_json::json!({ "agents": [{ "name": "lexer" }] }),
            output: Some(output.into()),
            is_error: false,
            running: false,
            agents,
        };
        let mut e = Entry::new(item("## lexer (session abc)\nAll good.\nDetails follow.", vec![a]));
        let folded = text_of(e.lines(80, false, 0, ""));
        assert_eq!(folded[0], "● spawn_agents  1 agent · 1 done");
        assert_eq!(folded.last().unwrap().trim(), "ctrl+o shows the full reports");
        assert!(!folded.iter().any(|l| l.contains("Details follow")));
        assert!(text_of(e.lines(80, true, 0, "")).iter().any(|l| l.contains("Details follow")));
        // Without agent records (a session from before they existed) it is an ordinary tool line.
        let mut plain = Entry::new(item("report", Vec::new()));
        assert_eq!(text_of(plain.lines(80, false, 0, ""))[0], "● spawn_agents lexer");
    }

    #[test]
    fn the_working_directory_itself_is_shown_as_a_dot() {
        let cwd = "/home/me/proj";
        assert_eq!(relative_to("cd /home/me/proj && ls -l src", cwd), "cd . && ls -l src");
        assert_eq!(relative_to("cat /home/me/proj/src/lib.rs", cwd), "cat src/lib.rs");
        assert_eq!(relative_to("ls /home/me/proj/", cwd), "ls .");
        assert_eq!(relative_to("ls /home/me/proj", cwd), "ls .");
        assert_eq!(relative_to("ls /home/me/proj2/x /home/me/proj-old", cwd), "ls /home/me/proj2/x /home/me/proj-old");
        assert_eq!(relative_to("In directory /home/me/proj, count files", cwd), "In directory ., count files");
        assert_eq!(relative_to("nothing here", cwd), "nothing here");
        assert_eq!(relative_to("/etc/hosts", "/"), "/etc/hosts");
    }

    #[test]
    fn list_items_wrap_under_their_own_text() {
        let lines = text_of(&markdown("1. alpha beta gamma delta epsilon\n   - nested item that is long enough to wrap\nplain text that wraps around", 22));
        assert_eq!(lines[0], "1. alpha beta gamma");
        assert_eq!(lines[1], "   delta epsilon");
        assert_eq!(lines[2], "   - nested item that");
        assert!(lines[3].starts_with("     is long"), "{lines:#?}");
        assert!(lines.last().unwrap().starts_with("around") || !lines.last().unwrap().starts_with(' '), "{lines:#?}");
        assert!(lines.iter().all(|l| l.width() <= 22), "{lines:#?}");
        assert_eq!(list_indent("2024. A year, not a list"), 0);
    }

    #[test]
    fn wrapping_never_exceeds_the_width() {
        let lines = wrap(&"x".repeat(205), 40);
        assert_eq!(lines.len(), 6);
        assert!(lines.iter().all(|l| l.chars().count() <= 40));
    }
}
