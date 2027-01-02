//! The /help window: the manual, as sections that lay out and search cleanly.
//!
//! The help is a list of sections, each a list of rows. A row is a key or
//! command (the chord) and what it does; an empty chord is prose. Rendering
//! styles section headings, puts chords in their own column, wraps the
//! description under itself, and marks the search term wherever it appears.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::keys::{Action, KeyMap};
use super::render::wrap;

/// One help entry: a key or command and what it does. An empty chord is prose.
pub struct Row {
    pub chord: String,
    pub text: String,
}

pub struct Section {
    pub title: &'static str,
    pub rows: Vec<Row>,
}

impl Row {
    fn new(chord: impl Into<String>, text: impl Into<String>) -> Row {
        Row { chord: chord.into(), text: text.into() }
    }
}

/// The /help window's own state: what is being searched for, and how far it is scrolled.
pub struct Help {
    pub find: String,
    pub typing: bool,
    pub scroll: usize,
}

impl Help {
    pub fn new() -> Help {
        Help { find: String::new(), typing: false, scroll: 0 }
    }
}

/// The manual, with the live key bindings filled in.
pub fn sections(keys: &KeyMap) -> Vec<Section> {
    let mut all = manual(keys);
    // The packs' commands, after the manual's own: what each pack says of them.
    let packs: Vec<Row> = super::complete::commands()
        .iter()
        .filter(|c| super::complete::pack_command(c.name).is_some())
        .map(|c| Row::new(format!("{} {}", c.name, c.args).trim_end().to_string(), c.does))
        .collect();
    if !packs.is_empty() {
        all.push(Section { title: "From packs", rows: packs });
    }
    all
}

fn manual(keys: &KeyMap) -> Vec<Section> {
    let k = |a: Action| keys.label(a);
    vec![
        Section {
            title: "Keys",
            rows: vec![
                Row::new("", "f1 or /keys lists every binding, with the [keys] name that rebinds it in config.toml. The ones here are the main actions, as they are bound now."),
                Row::new("", "With the mouse on: a click on a message's mark (›, ● and the like, the first two columns of its first line) copies the whole message to the clipboard, unwrapped and including a tool's full output; a click on [Copy] at the top of a code block copies just the block."),
                Row::new("", "Drag over the conversation to select any part of it; letting go copies it as it was written, wrapped lines joined and marks left behind. A double click takes a word or a path, a triple click the line. Esc lets go of the selection. Hold shift to drag a plain terminal selection instead."),
                Row::new(k(Action::Interrupt), "clear what is typed in the input; with nothing typed, interrupt the agent, or from a subagent go back"),
                Row::new(format!("{} / {}", k(Action::ScrollUp), k(Action::ScrollDown)), "scroll the conversation up and down"),
                Row::new("↑ / ↓", "earlier and later messages you sent (input history)"),
                Row::new(k(Action::ExpandTools), "expand or fold tool output"),
                Row::new(k(Action::Thinking), "show or hide the model's thinking"),
                Row::new(k(Action::Voice), "start or stop voice input"),
                Row::new(k(Action::Quit), "quit (work continues)"),
                Row::new(k(Action::Files), format!("complete a command being typed; otherwise pop the file explorer in and out. In it, up/down moves, enter opens a folder or a file; with a vault connected the lower half lists its notes (shift+up/down moves between the halves, / then typing searches them, enter opens a note); {} leaves it shown", k(Action::Interrupt))),
                Row::new(k(Action::Panel), format!("pop the goal and work panel in and out. In it, up/down jumps to where each work item, subagent or milestone was last touched; enter opens a subagent; {} returns", k(Action::Interrupt))),
                Row::new("enter", "send; while the agent works, queue for its next step"),
                Row::new("alt+enter / ctrl+j", "new line"),
                Row::new("ctrl+c", "clear the input; again to interrupt; again to quit"),
            ],
        },
        Section {
            title: "Tabs",
            rows: vec![
                Row::new(k(Action::NewTab), "new tab (a session of its own)"),
                Row::new(k(Action::CloseTab), "close this tab (its work carries on)"),
                Row::new(format!("{} / {}", k(Action::NextTab), k(Action::PrevTab)), "next / previous tab"),
                Row::new(k(Action::GotoTab), "then 1 … 9 go to that tab; ←/→ (or n/p), t new, w close also work"),
                Row::new("", "A tab shows a spinner while it works, ! when it wants an approval, and • when it has finished since you last looked."),
            ],
        },
        Section {
            title: "Sessions",
            rows: vec![
                Row::new("/new", "start a fresh session"),
                Row::new("/clearsession", "start a fresh session (the same as /new)"),
                Row::new("/clear", "blank the screen; the conversation and its context stay"),
                Row::new("/resume <id>", "open a session by id"),
                Row::new("/sessions", "pick a session to resume"),
                Row::new("/title <text>", "rename this session"),
                Row::new("/theme [name]", "choose a colour theme (gruvbox, solarized, dracula, nord, tokyo-night, catppuccin, monokai, one-dark, amber, phosphor, or your terminal's own); it is kept"),
                Row::new("/logs [errors]", "the daemon log in a window: e errors, w warnings, i info, a all; s this session or all; / find text; l wraps long lines or cuts them off"),
                Row::new("/config", "every setting in config.toml with what it is for: enter changes one, d puts it back to its default, D all of them, u undoes, / finds, s saves and has the daemon read it"),
                Row::new("/phone [on | off | pair | forget <phone>]", "the narsil app on a phone, as `narsil phone` looks after it: alone, whether phones can connect and which are paired; on lets them in over your tailnet (and has tailscale serve it), off lets none; pair shows a QR code to scan in the app, good once for five minutes; forget cuts one off for good. A paired phone can have the agent do anything it can do here"),
                Row::new("/daemonrestart", "stop and start the daemon (after an update, say) and reconnect every tab"),
                Row::new("/wizard", "set narsil up again, as `narsil setup` does, with what was answered before as what is offered: backend, key, model, permissions, sudo, vault. The terminal is its own until it is done; then the daemon is restarted on the new settings. /setup is the same"),
                Row::new("/files", format!("the file explorer on the left ({}): the folder this session works in, with what narsil made (+), changed (~), read (○) and is on now (▶); elsewhere, in grey. With a vault connected, the lower half lists its notes: shift+up/down switches halves, / then typing searches them, enter opens a note", k(Action::Files))),
                Row::new("/cleargoal", "clear the side panel: drop what is unfinished in this directory's plan (and cancel this session's goal); what was done stays on record"),
                Row::new("! <command>", "run a shell command yourself, where the session is: on this machine, or on its host over ssh. The frame of the input and its tab turn to say so as soon as ! is typed. What it prints is shown, and the agent finds it there when you next ask something; esc stops one that is running"),
                Row::new("/cd <directory>", "move this session to another directory (tab completes folder names): its commands, project memory and work plan are then that directory's"),
                Row::new("/continue", "pick up an interrupted or paused session where it stopped"),
                Row::new("/resend", "send a prompt again: the last one that got no reply, or the one under [retry]"),
                Row::new("/compact", "summarize the conversation and start a fresh context"),
            ],
        },
        Section {
            title: "Goals",
            rows: vec![
                Row::new("/goal <text>", "start a goal here"),
                Row::new("/goal", "list goals"),
                Row::new("/pause", "pause this goal"),
                Row::new("/continue", "resume it"),
            ],
        },
        Section {
            title: "Work",
            rows: vec![
                Row::new("", "The side panel shows it: ✓ done  ▶ in progress  ○ ready  · blocked  ? waiting on you. It survives compaction, restarts and new sessions; narsil work prints it outside the TUI."),
            ],
        },
        Section {
            title: "Subagents",
            rows: vec![
                Row::new("", "They appear live in the conversation and in the side panel, under the work item each holds."),
                Row::new("/agents", "list them; enter opens one"),
                Row::new("/back · esc", "return from a subagent"),
                Row::new("/pause", "while viewing a subagent, stops just that one"),
            ],
        },
        Section {
            title: "Obsidian",
            rows: vec![
                Row::new("", "◈ in purple marks everything that touches your vault: a search or read of your notes, a file tool or command that reaches into it, and the notes narsil names when you ask for something. The status line shows ◈ vault, how many parts of it you have closed, and when it is away."),
                Row::new("/vault", "how the vault is reached and why it is away, look again, and change its settings"),
            ],
        },
        Section {
            title: "Another machine",
            rows: vec![
                Row::new("", "⇄ in orange marks a session at work on another machine over SSH: in the header beside narsil's name, in the status line, on the frame of the input, and on anything you are asked to approve. Its shell and file tools act on that host; nothing of narsil's is installed there, and memory, the plan and the model stay here."),
                Row::new("/ssh", "the hosts and which one this session is on: enter works there, t tests one, a adds one, ? explains"),
                Row::new("/ssh <host> [directory]", "move this session straight to a host"),
                Row::new("/ssh off", "come back to this machine"),
                Row::new("! <command>", "on a host, a command of your own runs there too"),
            ],
        },
        Section {
            title: "MCP servers",
            rows: vec![
                Row::new("/mcp", "the servers and how each stands: add one, sign in, switch on and off, refresh"),
                Row::new("/packs", "the packs added and what each brings: add one, update, switch on and off, remove"),
                Row::new("/doctor", "narsil's health on this machine: config, model backends, the daemon and its service, sudo, memory, the vault; r looks again"),
            ],
        },
        Section {
            title: "Kubernetes",
            rows: vec![
                Row::new("/kubenodes", "the cluster behind kubeconfig: how many nodes it has, the accelerators attached to them, and which are ready"),
                Row::new("/kubeconfig [context]", "choose the context the cluster is read through: a kind cluster, then back; `auto` follows the kubeconfig"),
            ],
        },
        Section {
            title: "Memory",
            rows: vec![
                Row::new("/memory [query]", "list or search"),
                Row::new("/remember <text>", "save a global memory"),
                Row::new("/forget <id>", "delete a memory and its note"),
            ],
        },
        Section {
            title: "Models",
            rows: vec![
                Row::new("/model", "pick a model from every configured provider: type to filter, enter selects, tab switches between this session, new sessions and subagents"),
                Row::new("/model <text>", "the same, already filtered; a full provider/model-id switches at once"),
                Row::new("/provider [name]", "list the providers, or one provider's models (add providers: narsil setup)"),
            ],
        },
        Section {
            title: "Seeing what it did",
            rows: vec![
                Row::new("/trace", "the tree that was walked: each decision the model made, the tools it then ran and what came back, subagents under the call that started them, timings"),
                Row::new("/stats", "where the time and tokens went, per model and per tool (outside the TUI: narsil trace [id] --flamegraph out.svg, narsil stats)"),
            ],
        },
        Section {
            title: "Settings",
            rows: vec![
                Row::new("/auto · /ask", "permission mode"),
                Row::new("/reload", "re-read config.toml"),
                Row::new("/quit", "leave narsil (work carries on); /exit and /q are the same"),
            ],
        },
        Section {
            title: "Typing",
            rows: vec![
                Row::new("", "Typing while the agent works queues your message; it is delivered at the next step. Commands complete as you type: the rest of the best match shows dimmed, tab or right takes it, and more tabs walk through the others."),
            ],
        },
    ]
}

fn heading() -> Style {
    Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD)
}

/// The chord's column: what a key or command is written in.
fn chord() -> Style {
    Style::new().fg(Color::Cyan)
}

/// Where the search term is marked, as a match found.
fn hit() -> Style {
    Style::new().bg(Color::Yellow).fg(Color::Black)
}

/// `text` as spans, every occurrence of `find` marked, the rest in `base`.
/// Case is ignored; the mark is on the original text, not the lowercased copy.
fn marked(text: &str, find: &str, base: Style) -> Vec<Span<'static>> {
    let q = find.trim();
    if q.is_empty() {
        return vec![Span::styled(text.to_string(), base)];
    }
    let ql = q.to_lowercase();
    let lower = text.to_lowercase();
    let mut spans = Vec::new();
    let mut at = 0usize;
    while let Some(rel) = lower[at..].find(&ql) {
        let start = at + rel;
        let end = start + ql.len();
        if start > at {
            spans.push(Span::styled(text[at..start].to_string(), base));
        }
        spans.push(Span::styled(text[start..end].to_string(), hit()));
        at = end;
        if at >= lower.len() {
            break;
        }
    }
    if at < text.len() {
        spans.push(Span::styled(text[at..].to_string(), base));
    }
    spans
}

/// One wrapped line, `prefix` indentation first.
fn prefixed(prefix: String, text: &str, find: &str, base: Style) -> Line<'static> {
    let mut spans = vec![Span::raw(prefix)];
    spans.extend(marked(text, find, base));
    Line::from(spans)
}

fn render_row(row: &Row, chord_w: usize, width: usize, find: &str, out: &mut Vec<Line<'static>>) {
    let indent = 2;
    if row.chord.is_empty() {
        for piece in wrap(&row.text, width.saturating_sub(indent)) {
            out.push(prefixed(" ".repeat(indent), &piece, find, Style::new()));
        }
        return;
    }
    // The chord column is the section's widest chord, but never so wide that
    // it leaves no room for the description (and never wider than the window).
    let column = chord_w.min(width.saturating_sub(indent + 2 + 8));
    let cw = row.chord.chars().count();
    let text_w = width.saturating_sub(indent + column + 2).max(8);
    let pieces = wrap(&row.text, text_w);
    if cw <= column {
        // The chord sits in its column on the first line, the description wraps under it.
        let mut padded = row.chord.clone();
        padded.push_str(&" ".repeat(column - cw));
        let mut first = vec![Span::raw(" ".repeat(indent))];
        first.extend(marked(&padded, find, chord()));
        first.push(Span::raw("  ".to_string()));
        first.extend(marked(&pieces[0], find, Style::new()));
        out.push(Line::from(first));
        let cont = " ".repeat(indent + column + 2);
        for piece in &pieces[1..] {
            out.push(prefixed(cont.clone(), piece, find, Style::new()));
        }
    } else {
        // A chord longer than the column gets its own lines, then the description.
        for piece in wrap(&row.chord, width.saturating_sub(indent)) {
            out.push(prefixed(" ".repeat(indent), &piece, find, chord()));
        }
        for piece in &pieces {
            out.push(prefixed(" ".repeat(indent), piece, find, Style::new()));
        }
    }
}

/// The help as styled lines for a content area `width` cells wide, narrowed to
/// what matches `find` (everything when it is empty).
pub fn render(keys: &KeyMap, find: &str, width: usize) -> Vec<Line<'static>> {
    let q = find.trim().to_lowercase();
    let mut out = Vec::new();
    for sec in sections(keys) {
        let rows: Vec<&Row> = if q.is_empty() {
            sec.rows.iter().collect()
        } else {
            sec.rows.iter().filter(|r| r.chord.to_lowercase().contains(&q) || r.text.to_lowercase().contains(&q)).collect()
        };
        if rows.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(Line::raw(String::new()));
        }
        out.push(Line::from(Span::styled(format!(" {}", sec.title), heading())));
        let chord_w = rows.iter().map(|r| r.chord.chars().count()).max().unwrap_or(0).min(26);
        for row in rows {
            render_row(row, chord_w, width, find, &mut out);
        }
    }
    if out.is_empty() {
        out.push(Line::from(Span::styled(format!(" Nothing in the help matches “{}”. / starts a new search, esc closes.", find.trim()), Style::new())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeysConfig;

    fn keys() -> KeyMap {
        KeyMap::from_config(&KeysConfig::default())
    }

    #[test]
    fn every_section_has_a_title_and_rows_and_something_to_search() {
        let secs = sections(&keys());
        assert!(secs.len() >= 12, "the manual has grown to {} sections", secs.len());
        for sec in &secs {
            assert!(!sec.title.is_empty());
            assert!(!sec.rows.is_empty(), "{} has no rows", sec.title);
            assert!(sec.rows.iter().any(|r| !r.text.is_empty()), "{} is all empty", sec.title);
        }
    }

    #[test]
    fn an_empty_search_shows_every_section() {
        let lines = render(&keys(), "", 80);
        let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        for title in ["Keys", "Tabs", "Sessions", "Models", "Obsidian"] {
            assert!(text.iter().any(|l| l.trim() == title), "{title} missing from the help");
        }
    }

    #[test]
    fn a_search_narrows_to_the_matching_rows() {
        let lines = render(&keys(), "theme", 80);
        let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert!(text.iter().any(|l| l.contains("/theme")), "{text:#?}");
        assert!(text.iter().any(|l| l.contains("colour theme")), "{text:#?}");
        // A section about something else is gone.
        assert!(!text.iter().any(|l| l.trim() == "Obsidian"), "unrelated section should be filtered out");
    }

    #[test]
    fn a_search_with_no_hits_says_so() {
        let lines = render(&keys(), "qqqzzz", 80);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].to_string().contains("Nothing in the help matches"));
    }

    #[test]
    fn every_line_fits_the_width() {
        for width in [40usize, 60, 90, 120] {
            for l in render(&keys(), "", width) {
                assert!(l.width() <= width, "at {width}: {l:?}");
            }
        }
    }

    #[test]
    fn the_search_term_is_marked() {
        let spans = marked("choose a colour theme", "theme", Style::new());
        let hit_span = spans.iter().find(|s| s.style.bg == Some(Color::Yellow));
        assert!(hit_span.is_some(), "no highlighted span in {spans:#?}");
    }
}
