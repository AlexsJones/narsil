//! The terminal UI: a client of the daemon. Closing it never stops any work;
//! reopening it shows the session exactly as the daemon has it.

mod clipboard;
pub(crate) mod clipimage;
pub(crate) mod complete;
mod files;
mod help;
mod input;
pub mod k8sview;
mod keys;
mod mcp;
mod ssh;
mod models;
pub(crate) mod packs;
mod packview;
pub(crate) mod quick;
mod render;
mod select;
pub(crate) mod settings;
pub(crate) mod theme;
pub(crate) mod trace;
mod vault;
mod viz;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event as TermEvent,
    EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use futures_util::StreamExt;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block as UiBlock, Clear, Paragraph, Wrap};
use serde_json::Value;
use tokio::sync::mpsc;

use self::input::InputBox;
use self::keys::{Action, KeyMap};
use self::models::{Picker, Target};
use self::render::{Entry, Item, Mark, SPINNER, agent_label, agent_mark, agent_status, markdown_laid, wrap};
use self::select::{Selection, Spot};
use crate::client::Conn;
use crate::config::{Config, Paths};
use crate::context;
use crate::proto::{ApprovalInfo, Command, Envelope, Event, ProviderModels};
use crate::store::{AgentInfo, Goal, Session, Store};
use crate::work::{Item as WorkItem, Overview};
use crate::types::{Block, MsgKind, Role, StoredMessage};
use crate::util::{first_line, fmt_age, fmt_duration, fmt_tokens, home, now};
use crate::voice;

pub struct Opts {
    pub session: Option<String>,
    pub cont: bool,
    pub pick: bool,
    pub cwd: String,
}

enum Overlay {
    None,
    /// What a pack's command answered, drawn: see `packview`.
    Pack(packview::PackView),
    /// The packs added, and what `narsil pack` does to them: see `packs`.
    Packs(packs::PacksView),
    Sessions { list: Vec<Session>, sel: usize },
    Goals { list: Vec<Goal>, sel: usize },
    /// The subagents of the session on screen, read live at draw time.
    Agents { sel: usize },
    Models(Picker),
    Providers { data: Picker, sel: usize },
    Text { title: String, lines: Vec<String>, scroll: usize },
    /// What the session did, step by step: its state is in `App::trace`.
    Trace,
    /// How long a goal with no finish line may work: asked when it turns out to have none.
    Budget { goal: String, sel: usize },
    /// The themes, the one under the selection in force as it is moved over, and the one to go back to.
    Themes { sel: usize, before: String },
    /// How the Obsidian vault is reached, and its settings.
    Vault(vault::VaultView),
    /// The MCP servers, as the daemon sees them.
    Mcp(mcp::McpView),
    /// The machines a session can work on over SSH, and which this one is on.
    Ssh(ssh::SshView),
    /// The Kubernetes cluster behind kubeconfig: its nodes and their accelerators.
    K8s(k8sview::K8sView),
    /// narsil's health on this machine: the checks as they come in, whether more are
    /// coming, which asking they answer, and how far down the window has been read.
    Doctor { checks: Vec<crate::doctor::Check>, looking: bool, run: u64, scroll: usize },
    /// The kubeconfig contexts there are to read the cluster through: `auto` first, then each.
    #[cfg_attr(not(feature = "k8s"), allow(dead_code))]
    Kube { rows: Vec<crate::k8s::Listed>, sel: usize },
    /// The manual, searchable.
    Help(help::Help),
    /// Every setting in config.toml, to change, put back to its default, and save.
    Config(settings::ConfigView),
}

/// Before a line of a text window that is a row of a QR code: drawn black on white, whatever
/// the terminal's colours, since a camera may not read one that is inside out.
const QR_ROW: char = '\u{e000}';

/// Before a line of a text window that is a command for the reader to run: it stands on its
/// own line, drawn to be seen, and a key copies it whole. Never left inside a sentence.
const COMMAND_ROW: char = '\u{e001}';

/// What can be given to a goal with no finish line: what is shown, and the action that gives it.
const BUDGETS: [(&str, &str); 7] = [
    ("30 minutes", "limit 30m"),
    ("1 hour", "limit 1h"),
    ("3 hours", "limit 3h"),
    ("3 more turns", "limit 3t"),
    ("10 more turns", "limit 10t"),
    ("until I stop it", "limit none"),
    ("pause it now", "pause"),
];

/// The /trace window: the recorded steps, which runs are shut, and where the cursor is.
struct TraceView {
    spans: Vec<crate::store::SpanRow>,
    notes: crate::telemetry::Notes,
    folded: std::collections::HashSet<i64>,
    /// The row the cursor is on, by the span it stands for.
    sel: i64,
    /// How far down the detail window has been read.
    scroll: usize,
    failed_only: bool,
    /// Stay on the latest step while the session works.
    follow: bool,
    loaded: Instant,
    /// Goes up each time the steps are read again, so the detail is laid out afresh.
    version: u64,
    /// The detail of the row under the cursor as last laid out: (row, width, version, lines).
    detail: std::cell::RefCell<Option<(i64, usize, u64, Vec<(trace::Tone, String)>)>>,
}

/// What the /logs window is showing: how serious, whose, and holding what.
struct LogView {
    /// 0 everything, 1 info and up, 2 warnings and errors, 3 errors only.
    min: u8,
    /// Only this session (with its subagents), or every session and the daemon itself.
    mine: bool,
    find: String,
    /// The text to find is being typed.
    typing: bool,
    /// Long lines run on to the next line, in full, instead of being cut off at the edge.
    wrap: bool,
}

impl LogView {
    fn title(&self, session: Option<&str>) -> String {
        let level = ["everything", "info and up", "warnings and errors", "errors only"][self.min.min(3) as usize];
        let whose = match (self.mine, session) {
            (true, Some(id)) => format!("session {id}"),
            _ => "all sessions".to_string(),
        };
        let find = match (self.typing, self.find.is_empty()) {
            (true, _) => format!(" · find: {}▏", self.find),
            (false, false) => format!(" · find: {}", self.find),
            _ => String::new(),
        };
        format!("logs · {whose} · {level}{find}{}", if self.wrap { "" } else { " · long lines cut" })
    }
}

/// The indices of `notes` whose path contains `search` (with the leading `/` and
/// without it being meaningful): every note when the search is empty. Case is ignored.
fn vault_notes_matching(notes: &[std::path::PathBuf], search: &str) -> Vec<usize> {
    let q = search.trim_start_matches('/').to_lowercase();
    if q.is_empty() {
        return (0..notes.len()).collect();
    }
    notes
        .iter()
        .enumerate()
        .filter(|(_, path)| path.to_string_lossy().to_lowercase().contains(&q))
        .map(|(i, _)| i)
        .collect()
}

/// How a window's width is shared between the explorer on the left and the
/// objectives panel on the right, each wanted or not: the width of each (0:
/// not shown). Both are shown whenever the conversation between them can
/// keep `MAIN` columns, which holds from an 80-column window up; they take
/// more as the window widens, up to a limit. In a window too narrow for both,
/// the one asked for last stays.
fn side_widths(total: u16, files: bool, panel: bool, files_last: bool) -> (u16, u16) {
    const MAIN: u16 = 34;
    const FILES: (u16, u16) = (20, 38);
    const PANEL: (u16, u16) = (24, 46);
    let spare = total.saturating_sub(MAIN);
    let alone = |share: u16, (least, most): (u16, u16)| if spare >= least { share.clamp(least, most).min(spare) } else { 0 };
    match (files, panel) {
        (false, false) => (0, 0),
        (true, false) => (alone(total / 4, FILES), 0),
        (false, true) => (0, alone(total / 3, PANEL)),
        (true, true) if spare >= FILES.0 + PANEL.0 => {
            let mut f = (total as u32 * 26 / 100).clamp(FILES.0 as u32, FILES.1 as u32) as u16;
            let mut p = (total as u32 * 30 / 100).clamp(PANEL.0 as u32, PANEL.1 as u32) as u16;
            // Give back to the conversation what it is short of: the panel first, then the explorer.
            let over = (f + p).saturating_sub(spare);
            let from_panel = over.min(p - PANEL.0);
            p -= from_panel;
            f -= (over - from_panel).min(f - FILES.0);
            (f, p)
        }
        (true, true) if files_last => (alone(total / 4, FILES), 0),
        (true, true) => (0, alone(total / 3, PANEL)),
    }
}

/// The colour of each part of a log line.
fn log_style(part: crate::telemetry::LogPart) -> Style {
    use crate::telemetry::LogPart::*;
    match part {
        Time | Mark | Key => Style::new().fg(Color::DarkGray),
        Level(3) => Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
        Level(2) => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        Level(1) => Style::new().fg(Color::Green),
        Level(_) => Style::new().fg(Color::Cyan),
        Session => Style::new().fg(Color::LightBlue),
        Agent => Style::new().fg(Color::Yellow),
        Goal => Style::new().fg(Color::Magenta),
        Value => Style::new().fg(Color::Cyan),
        // What happened is plain, unless it is trouble; detail that was asked for recedes.
        Text(3) => Style::new().fg(Color::Red),
        Text(2) => Style::new().fg(Color::Yellow),
        Text(0) => Style::new().fg(Color::DarkGray),
        Text(_) => Style::new(),
    }
}

/// One row of the side panel.
struct Nav {
    text: String,
    /// More to show while the row is selected.
    detail: String,
    mark: &'static str,
    mark_style: Style,
    style: Style,
    /// The message to jump to; None for a section heading.
    anchor: Option<i64>,
    indent: usize,
    /// Which row to start on and keep in view: the objective in progress (2),
    /// else a subagent that is running (1).
    rank: u8,
    /// A subagent session that enter opens.
    open: Option<String>,
    /// A goal that enter switches the session to.
    goal: Option<String>,
    /// Enter restores everything hidden from the panel.
    restore: bool,
}

/// One objective in the panel: a top-level work tree and the goal it serves.
struct Objective {
    /// The root work item's id.
    id: String,
    /// Heading text: the goal's objective, or the item's own title.
    label: String,
    /// The goal id, when the tree belongs to a goal.
    goal: Option<String>,
}

/// A phone that is connected: its name, and the session it is in with that session's root.
#[derive(Clone, Debug, PartialEq)]
struct PhoneHere {
    name: String,
    session: String,
    root: String,
}

/// How often the daemon is asked which phones are connected.
const PHONES_EVERY: Duration = Duration::from_secs(3);

enum Bg {
    /// A `!` command has ended: the name it was given, and what the daemon said of it.
    Shell { id: String, result: Result<Value, String> },
    Done { label: String, result: Result<Value, String> },
    Voice(Result<String, String>),
    Models { result: Result<Value, String>, view: PickerView },
    /// What the providers offer, asked for by the super bar to put on its strip.
    QuickModels(Result<Value, String>),
    /// One of /doctor's checks, for the asking with this number; None when that asking is done.
    Doctor(u64, Option<crate::doctor::Check>),
    /// The vault at `root` has been looked at: `full` when its drive and server were too, for /vault.
    Vault { root: std::path::PathBuf, link: crate::obsidian::Link, full: bool, real: Option<std::path::PathBuf> },
    /// The daemon's answer about MCP servers, for /mcp: the servers as they now
    /// stand, and what to say if it was something done to one.
    Mcp { result: Result<Value, String>, done: Option<String> },
    /// The daemon's answer about SSH hosts, for /ssh, and what was asked.
    Ssh { asked: SshAsked, result: Result<Value, String> },
    /// The daemon's count of calls for the activity visualiser: the live one, or the history.
    Viz { live: bool, result: Result<Value, String> },
    /// The phones connected now, and the session each is in (its own id, and its root's).
    Phones(Vec<PhoneHere>),
    /// The connected vault's notes, relative to its root, found off the UI thread.
    VaultNotes { root: std::path::PathBuf, notes: Vec<std::path::PathBuf> },
    /// The Kubernetes cluster behind kubeconfig, read off the UI thread: its
    /// nodes and their accelerators, or why they could not be read.
    #[cfg_attr(not(feature = "k8s"), allow(dead_code))]
    K8s(Result<k8sview::Cluster, crate::k8s::ReadError>),
    /// A pod's logs, read for the /kubenodes window.
    #[cfg_attr(not(feature = "k8s"), allow(dead_code))]
    K8sLogs(k8sview::LogKey, Result<Vec<String>, String>),
    /// What a pack's tool answered: the pack window and the page of it the call was for,
    /// and the answer.
    Pack(u64, u64, Result<Value, String>),
    /// What a job of the /packs window said, and which job.
    Packs(u64, packs::Said),
}

/// What the daemon was asked about SSH hosts.
enum SshAsked {
    /// The hosts there are, or a change to them: what to say when it is made.
    Hosts(Option<String>),
    /// To reach this host: to move the session there, or only to say what is there.
    Open { host: String, go: bool },
}

/// What to open once the model lists have arrived.
enum PickerView {
    Models { only: Option<String>, filter: String },
    Providers,
}

/// Which half of the file explorer has the keyboard: the directory tree above,
/// or the connected vault's notes below.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FilesSide {
    Tree,
    Vault,
}

struct App {
    paths: Paths,
    cfg: Config,
    conn: Arc<Conn>,
    store: Store,
    cwd: String,
    /// The directory on this machine a session on another comes back to.
    local_dir: String,
    session: Option<Session>,
    goal: Option<Goal>,
    /// Every goal belonging to the project on screen, for naming work trees.
    goals: Vec<Goal>,
    /// The work items of the project on screen.
    work: Overview,
    /// Where in this session's transcript each item was last touched.
    work_anchors: std::collections::HashMap<String, i64>,
    /// The session that last did something to each item.
    work_owners: std::collections::HashMap<String, String>,
    /// Goal milestones found in the transcript: (text, message id, the call that recorded it).
    milestones: Vec<(String, i64, String)>,
    /// Every subagent in this session tree, in creation order.
    agents: Vec<AgentInfo>,
    /// When a subagent was opened from a scrolled-back view: the spawn call to return to.
    back_to: Option<String>,
    panel_visible: bool,
    panel_hidden: bool,
    /// The activity visualiser at the foot of the panel.
    viz: viz::Viz,
    panel_focus: bool,
    panel_sel: usize,
    /// Which objective tree the panel is focused on: the one expanded and walked
    /// by up/down, moved with left/right.
    panel_objective: usize,
    /// Scroll the transcript to this message on the next draw.
    jump: Option<i64>,
    /// Message currently being turned into entries.
    cur_msg: i64,
    entries: Vec<Entry>,
    last_msg_id: i64,
    stream: String,
    stream_thinking: String,
    input: InputBox,
    scroll: usize,
    /// How many lines the conversation came to at the last draw, and how wide they were laid.
    drawn: (usize, usize),
    view_h: usize,
    /// The `[Copy]` tags on screen at the last draw: (row, first column, end column, text to copy).
    copy_hits: Vec<(u16, u16, u16, String)>,
    /// `[copy]` and `[retry]` under a prompt, on screen at the last draw.
    prompt_hits: Vec<(u16, u16, u16, PromptHit)>,
    /// Where the conversation's text was last drawn, and the first of its laid lines showing there.
    text_at: Rect,
    text_top: usize,
    /// What the mouse has picked out of the conversation, if anything.
    select: Option<Selection>,
    /// The last press on the conversation: when, in which cell, and how many in a row it made.
    presses: Option<(Instant, (u16, u16), u8)>,
    /// The /kubenodes node boxes on screen at the last draw: (row, first
    /// column, end column, the box's place among the nodes showing), one
    /// entry a line of a box, for clicking a box open.
    k8s_hits: Vec<(u16, u16, u16, usize)>,
    /// The cluster as the side panel's strip shows it, read in the
    /// background while the strip is on screen; it moves into the /kubenodes
    /// window when that opens, so the window starts with what is known.
    k8s_strip: Option<k8sview::K8sView>,
    /// Where the strip was drawn, for a click to open the window.
    k8s_strip_at: Option<Rect>,
    /// How many times /doctor has been asked, so that answers to an earlier asking are let go.
    doctor_runs: u64,
    /// Where the /kubeconfig window's rows were drawn, and which row is the first showing.
    kube_at: (Rect, usize),
    /// The quick bar of slash commands, while it is up, and where it was last drawn.
    quick: Option<quick::Bar>,
    quick_at: Rect,
    /// The sections on the bar's frame, where each was last drawn, for the mouse.
    quick_tabs: Vec<(Rect, usize)>,
    /// The commands run last, the latest first: the bar's first section.
    quick_recent: Vec<usize>,
    /// The models the providers offer, once the bar has asked for them.
    quick_models: Option<Vec<String>>,
    /// The theme that was in force before the bar began trying others on.
    quick_theme: Option<String>,
    /// The tab on the input's frame that the bar slides out of, where it was last drawn.
    quick_tab: Rect,
    /// When the bar began to slide out, and how long it takes: nothing in a test.
    quick_since: Instant,
    quick_slide: Duration,
    /// What has been typed into the bar since it came up, to be put in the input if the
    /// typing turns out to be a command written by hand; None once the bar has been moved
    /// about in, when what was typed was for the bar. And the plain key that brought it up.
    quick_raw: Option<String>,
    quick_key: Option<char>,
    /// Added to the clock that times the slashes: nothing, outside a test.
    clock: Duration,
    /// The slashes as they arrive, to tell the key held down from the key typed.
    slashes: quick::Slashes,
    /// A second slash under the open bar, and when it came: a second tap, to put the bar away
    /// and be typed, or the first repeat of the key held down. What follows it tells which.
    quick_second: Option<Instant>,
    /// Set once the cluster read failed because there is no kubeconfig to
    /// infer; the strip then stays away rather than complain, until a read
    /// succeeds (through the /kubenodes window) or narsil restarts.
    k8s_no_config: bool,
    run_state: String,
    overlay: Overlay,
    approvals: VecDeque<ApprovalInfo>,
    expanded: bool,
    show_thinking: bool,
    spin: usize,
    /// Time to draw the last frame and the slowest one, in milliseconds.
    frame_ms: (u64, u64),
    last_width: u16,
    dirty: bool,
    quit: bool,
    flash: Option<(String, Instant)>,
    last_ctrl_c: Option<Instant>,
    /// The `!` commands still running, by the names they were given.
    shells: Vec<String>,
    shell_count: u64,
    recorder: Option<voice::Recorder>,
    transcribing: bool,
    /// Permission mode chosen with /auto or /ask before the session exists.
    pending_mode: Option<String>,
    /// Model chosen with /model before the session exists.
    pending_model: Option<String>,
    /// While tab is cycling through commands: what was typed, and which match is shown.
    completing: Option<(String, usize)>,
    /// An open /trace or /stats: which, when it was last read, and whether it follows the latest steps.
    live_view: Option<(&'static str, Instant, bool)>,
    /// What this session and its subagents have used so far, for the status bar.
    meter: crate::usage::Tokens,
    /// The request in hand: the message that asked for it (0: none).
    open_request: i64,
    /// While a session's history is being put on screen: what each of its requests used.
    past_receipts: Option<std::collections::HashMap<i64, crate::usage::Tokens>>,
    /// The file explorer on the left: shown, and whether the keyboard is in it.
    files_visible: bool,
    files_focus: bool,
    files_sel: usize,
    /// Folders opened and shut by hand.
    files_folds: files::Folds,
    files_rows: Vec<files::Row>,
    /// When the journal was last read for it, and when the disk was last looked over.
    files_read: Option<Instant>,
    files_scanned: Option<Instant>,
    files_on_disk: std::collections::HashSet<std::path::PathBuf>,
    /// Of the two side panels, the explorer was the one asked for last: it is the one that
    /// stays if the window is too narrow for both.
    files_last: bool,
    /// The directory the explorer last showed, to notice a move at once.
    files_root: String,
    /// Which half of the explorer has the keyboard.
    files_side: FilesSide,
    /// The notes of the connected vault, relative to its root, for the lower half of the explorer.
    vault_notes: Vec<std::path::PathBuf>,
    /// The note in `vault_notes` the keyboard is on.
    vault_sel: usize,
    /// When the vault's notes were last asked for, so the ask is not sent every tick.
    vault_notes_asked: Option<Instant>,
    /// The root the notes were listed from, so a changed or away vault is noticed.
    vault_notes_root: std::path::PathBuf,
    /// The search typed after `/` in the vault half: "/" while searching, "" otherwise.
    vault_search: String,
    /// The request cleared from the panel with /cleargoal: the message it was, so a later one shows again.
    objective_cleared: Option<i64>,
    /// Work the user cleared from the panel with /cleargoal: top-level items no longer shown here.
    work_cleared: std::collections::HashSet<String>,
    /// Work the user hid from the panel with the clear key: each objective's root
    /// item and the goal it serves, kept in a small per-project file across restarts.
    work_hidden: Vec<crate::work::HiddenObjective>,
    /// The /logs window's filters, while it is open.
    logs: Option<LogView>,
    /// The /trace window, while it is open.
    trace: Option<TraceView>,
    /// The goals (and the state they were in) that the budget window has been shown for.
    budget_asked: std::collections::HashSet<String>,
    /// The Obsidian vault: None when none is set, else whether it can be reached, and when that was last checked.
    vault: Option<(bool, Instant)>,
    /// When the vault was last asked after. The asking is done off this thread: a network drive
    /// out of reach takes its time to say nothing.
    vault_asked: Instant,
    /// Whether it has been said that `[obsidian] vault` names the folder above the vault.
    vault_inside_said: bool,
    bg_tx: mpsc::UnboundedSender<Bg>,
    /// The key bindings in force, shared by every tab.
    keys: Arc<KeyMap>,
    /// Set by /keys: the window opens the list of keys.
    want_keys: bool,
    /// Set by /daemonrestart: the window restarts the daemon and reconnects every tab.
    want_restart: bool,
    /// The phones connected to the daemon now, and when that was last asked.
    phones: Vec<PhoneHere>,
    phones_asked: Option<Instant>,
    /// Set by /setup: the window gives the terminal to `narsil setup`, then takes it back.
    want_setup: bool,
    /// The number of this tab's connection to the daemon.
    conn_id: u64,
    /// The file open in a window, if one is.
    file_view: Option<FileView>,
    /// A `g` was just pressed in a text window: another `g` means go to the top.
    text_gg: bool,
    /// How many lines of a text window the last frame could show: the most the
    /// view can scroll is `lines - text_body`, so the bottom is always full.
    text_body: usize,
    /// Its run ended while another tab was in front.
    unseen: bool,
    /// Where the input was last drawn, and how many of its visual lines are scrolled off the top.
    input_at: Rect,
    input_scroll: usize,
    /// The last cell the pointer was in, and which paste chip that should preview.
    mouse_at: Option<(u16, u16)>,
    preview_marker: Option<char>,
}

/// A window open on one file: its history in this session, then the file itself against git.
#[derive(Clone, Copy)]
struct FileView {
    /// Where in the conversation it was last touched.
    anchor: Option<i64>,
    /// The line of the window the file itself starts on. From there the first character of a
    /// line says what became of it, and the rest is the file's own.
    starts: usize,
}

/// What a tab's background work reports back, tagged with the tab it belongs to.
type Tagged<T> = (u64, T);

/// The window: one or more tabs, each a session of its own with its own
/// connection to the daemon, and what belongs to the window rather than to a
/// tab (the tab bar, the keys window).
struct Tabs {
    tabs: Vec<(u64, App)>,
    active: usize,
    next_id: u64,
    /// Each connection to the daemon has a number of its own: a tab that is given a new
    /// connection (the daemon was restarted) no longer answers to the old one's.
    next_conn: u64,
    keys: Arc<KeyMap>,
    /// The keys window, with how far it is scrolled, when it is open.
    keys_window: Option<usize>,
    /// Set by the "go to tab" key: the next key says which tab, or what to do with tabs.
    going: Option<Instant>,
    paths: Paths,
    cfg: Config,
    store: Store,
    /// Events from every tab's connection. None: that connection was lost.
    push_tx: mpsc::UnboundedSender<Tagged<Option<Envelope>>>,
    bg_tx: mpsc::UnboundedSender<Tagged<Bg>>,
    dirty: bool,
    /// Where the tab bar was last drawn: its row, and the columns a click there acts on.
    bar: Option<(u16, Vec<BarRegion>)>,
    /// The window that asks whether to close a tab, when it is open.
    closing: Option<Closing>,
}

/// The window asking whether to close a tab: which tab (by id, so it stays the same tab if others
/// close meanwhile), and where it and its buttons were last drawn.
struct Closing {
    id: u64,
    window: Rect,
    close: Rect,
    keep: Rect,
}

/// Where the close-a-tab window goes in `area`, for `text` lines that wrap at its width: the
/// window, its "close" button and its "keep" button.
fn lay_closing(area: Rect, text: &[String]) -> (Rect, Rect, Rect) {
    let w = area.width.saturating_sub(4).clamp(24, 64).min(area.width);
    let inner = w.saturating_sub(4).max(1) as usize;
    // Rows the text takes once wrapped, with one to spare for words pushed to the next line.
    let rows: usize = text.iter().map(|l| Line::raw(l.as_str()).width().div_ceil(inner).max(1)).sum();
    let spare = usize::from(rows > text.len());
    let h = ((rows + spare) as u16 + 4).min(area.height);
    let window = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    let (close_w, keep_w, gap) = (CLOSE_BUTTON.len() as u16, KEEP_BUTTON.len() as u16, 3);
    let left = window.x + (w.saturating_sub(close_w + gap + keep_w)) / 2;
    let y = window.y + h.saturating_sub(2);
    let close = Rect { x: left, y, width: close_w, height: 1 }.intersection(window);
    let keep = Rect { x: left + close_w + gap, y, width: keep_w, height: 1 }.intersection(window);
    (window, close, keep)
}

const CLOSE_BUTTON: &str = "[ close ]";
const KEEP_BUTTON: &str = "[ keep ]";

/// What a click on the tab bar does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BarHit {
    Tab(usize),
    New,
}

/// Columns of the tab bar, from `.0` up to but not including `.1`, and what a click there does.
type BarRegion = (u16, u16, BarHit);

/// The tab bar's spans, laid out from column `x`, and the regions a click acts on: one per tab
/// label and, with `plus`, a "+" after the last tab that opens a new one. Regions are clipped to
/// `width` columns; what starts beyond them cannot be clicked.
fn lay_bar(labels: Vec<(String, Style)>, plus: bool, hint: String, x: u16, width: u16) -> (Vec<Span<'static>>, Vec<BarRegion>) {
    let end = x.saturating_add(width);
    let mut spans = Vec::new();
    let mut regions = Vec::new();
    let mut at = x;
    let sep = || Span::styled("│", Style::new().fg(Color::DarkGray));
    let mut push = |span: Span<'static>, hit: Option<BarHit>, spans: &mut Vec<Span<'static>>, at: &mut u16| {
        let w = span.width() as u16;
        if let Some(hit) = hit
            && *at < end
        {
            regions.push((*at, at.saturating_add(w).min(end), hit));
        }
        *at = at.saturating_add(w);
        spans.push(span);
    };
    for (i, (label, style)) in labels.into_iter().enumerate() {
        push(Span::styled(label, style), Some(BarHit::Tab(i)), &mut spans, &mut at);
        push(sep(), None, &mut spans, &mut at);
    }
    if plus {
        push(Span::styled(" + ", Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD)), Some(BarHit::New), &mut spans, &mut at);
        push(sep(), None, &mut spans, &mut at);
    }
    push(Span::styled(hint, Style::new().fg(Color::DarkGray)), None, &mut spans, &mut at);
    (spans, regions)
}

/// What a click at `column` of the tab bar acts on, if anything.
fn bar_hit(regions: &[BarRegion], column: u16) -> Option<BarHit> {
    regions.iter().find(|(from, to, _)| (*from..*to).contains(&column)).map(|r| r.2)
}

/// What a click on `[copy]` or `[retry]` under a prompt does.
#[derive(Clone, Debug, PartialEq)]
enum PromptHit {
    Copy(String),
    Retry(String),
}

/// The conversation as laid out for a width: see `App::lay_transcript`.
struct Laid {
    lines: Vec<Line<'static>>,
    /// One for each line: how it came to be.
    marks: Vec<Mark>,
    /// Every `[Copy]` tag: (line, first column, end column, text).
    copies: Vec<(usize, u16, u16, String)>,
    /// `[copy]` and `[retry]` under a prompt: (line, first column, end column, what the click does).
    acts: Vec<(usize, u16, u16, PromptHit)>,
    /// The message asked after: (its id, its first line, the line after its last).
    target: Option<(i64, usize, usize)>,
}

/// The line under a prompt, and where `[copy]` and `[retry]` sit on it.
fn prompt_act_line() -> (Line<'static>, u16, u16, u16, u16) {
    let style = Style::new().fg(Color::Black).bg(Color::Cyan);
    let (indent, copy, retry) = ("  ", "[copy]", "[retry]");
    let copy_from = indent.len() as u16;
    let copy_to = copy_from + copy.len() as u16;
    let retry_from = copy_to + 1;
    let retry_to = retry_from + retry.len() as u16;
    let line = Line::from(vec![Span::raw(indent), Span::styled(copy, style), Span::raw(" "), Span::styled(retry, style)]);
    (line, copy_from, copy_to, retry_from, retry_to)
}

/// What a mouse button pressed on the tab bar does there.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BarPress {
    /// Go to the tab.
    Go(usize),
    /// Open a new tab.
    New,
    /// Ask whether to close the tab.
    Close(usize),
}

/// The action a `button` pressed on `hit` does: left goes to a tab or opens the "+", right asks
/// to close the tab under it.
fn bar_press(hit: BarHit, button: MouseButton) -> Option<BarPress> {
    match (hit, button) {
        (BarHit::Tab(i), MouseButton::Left) => Some(BarPress::Go(i)),
        (BarHit::Tab(i), MouseButton::Right) => Some(BarPress::Close(i)),
        (BarHit::New, MouseButton::Left) => Some(BarPress::New),
        _ => None,
    }
}

impl Tabs {
    /// A new connection to the daemon, with its events sent on under its number.
    async fn link(&mut self) -> Result<(Conn, u64)> {
        let mut conn = Conn::connect_or_start(&self.paths).await?;
        let mut pushes = conn.take_events();
        let number = self.next_conn;
        self.next_conn += 1;
        let all = self.push_tx.clone();
        tokio::spawn(async move {
            while let Some(env) = pushes.recv().await {
                if all.send((number, Some(env))).is_err() {
                    return;
                }
            }
            let _ = all.send((number, None));
        });
        Ok((conn, number))
    }

    /// Stop the daemon and start it again, with the narsil program as it is on disk now, and
    /// give every tab a new connection to it with its session taken up again.
    async fn restart_daemon(&mut self) {
        let program = crate::service::program();
        let ran = tokio::task::spawn_blocking(move || std::process::Command::new(&program).arg("restart").stdin(std::process::Stdio::null()).output()).await;
        let trouble = match ran {
            Ok(Ok(out)) if out.status.success() => None,
            Ok(Ok(out)) => Some(first_line(String::from_utf8_lossy(&out.stderr).trim(), 200)),
            Ok(Err(e)) => Some(format!("could not run narsil restart: {e}")),
            Err(e) => Some(format!("{e}")),
        };
        // Whatever happened, the old connections are gone: connect afresh (which starts a daemon if none is up).
        for i in 0..self.tabs.len() {
            match self.link().await {
                Ok((conn, number)) => {
                    let app = &mut self.tabs[i].1;
                    app.conn = Arc::new(conn);
                    app.conn_id = number;
                    app.approvals.clear();
                    if let Some(sid) = app.sid() {
                        if let Err(e) = app.attach(&sid).await {
                            app.error(format!("could not reopen session {sid}: {e:#}"));
                        }
                    }
                }
                Err(e) => self.tabs[i].1.error(format!("could not reconnect to the daemon: {e:#}")),
            }
        }
        let status = self.app().conn.call(Command::Status).await.ok();
        let version = status.as_ref().and_then(|s| s["version"].as_str()).unwrap_or("?").to_string();
        // On Linux a program replaced while it runs no longer has a file: this window is the old one.
        let stale = std::env::current_exe().is_ok_and(|exe| !exe.exists());
        let app = self.app();
        match trouble {
            Some(why) => app.error(format!("restarting the daemon: {why}")),
            None => app.note(format!(
                "the daemon was restarted (narsil {version}). Work that was in flight was suspended: goals pick up by themselves, a chat with /continue.{}",
                if stale { " This window is still the older program: quit and open narsil again to finish the update." } else { "" }
            )),
        }
        self.dirty = true;
    }

    /// /setup: hand the terminal to `narsil setup`, which asks what it asked the first time with
    /// the answers of then as what it offers, and take the terminal back when it is done. What
    /// was answered is put in force here: the daemon is restarted and every tab reconnected.
    async fn setup_again(&mut self, terminal: &mut ratatui::DefaultTerminal) {
        let mouse = self.cfg.tui.mouse;
        let _ = execute!(std::io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui::restore();
        // Ctrl-C leaves the setup, and is sent to this window with it: it is the setup's alone.
        #[cfg(unix)]
        let _held = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
        let program = crate::service::program();
        let ran = tokio::task::spawn_blocking(move || {
            let ran = std::process::Command::new(&program).args(["setup", "--no-restart"]).status();
            // What it said is gone from sight once the window is drawn again: wait to be told.
            println!("\nPress Enter to go back to narsil.");
            let _ = std::io::stdin().read_line(&mut String::new());
            ran
        })
        .await;
        *terminal = ratatui::init();
        let _ = execute!(std::io::stdout(), EnableBracketedPaste);
        if mouse {
            let _ = execute!(std::io::stdout(), EnableMouseCapture);
        }
        let _ = terminal.clear();
        self.dirty = true;
        match ran {
            Ok(Ok(status)) if status.success() => {
                // The daemon was started in an environment that may lack a key exported since,
                // so it is started again and not only told to read its settings.
                self.restart_daemon().await;
                for (_, app) in &mut self.tabs {
                    if let Ok(cfg) = Config::load(&app.paths) {
                        app.cfg = cfg;
                    }
                    app.check_vault();
                    app.quick_models = None;
                }
                if let Ok(cfg) = Config::load(&self.app().paths) {
                    self.cfg = cfg;
                }
            }
            Ok(Ok(_)) => self.app().note("narsil setup was left before its end: whatever it had not yet saved is as it was. /wizard asks again."),
            Ok(Err(e)) => self.app().error(format!("could not run narsil setup: {e}")),
            Err(e) => self.app().error(format!("{e}")),
        }
    }

    /// Open a tab on a fresh connection, in `cwd`. Returns its index.
    async fn open(&mut self, cwd: String) -> Result<usize> {
        let (conn, conn_id) = self.link().await?;
        let id = self.next_id;
        self.next_id += 1;
        let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<Bg>();
        let all = self.bg_tx.clone();
        tokio::spawn(async move {
            while let Some(msg) = bg_rx.recv().await {
                if all.send((id, msg)).is_err() {
                    return;
                }
            }
        });
        let mut app = App::new(self.paths.clone(), self.cfg.clone(), self.store.clone(), cwd, conn, bg_tx, self.keys.clone());
        app.conn_id = conn_id;
        self.tabs.push((id, app));
        self.dirty = true;
        Ok(self.tabs.len() - 1)
    }

    fn app(&mut self) -> &mut App {
        &mut self.tabs[self.active].1
    }

    fn go_to(&mut self, index: usize) {
        if index < self.tabs.len() {
            // The quick bar does not wait behind in the tab that is left.
            self.app().close_quick();
            self.active = index;
            let app = self.app();
            app.unseen = false;
            app.dirty = true;
            self.dirty = true;
        }
    }

    /// Go to a tab by its number in the bar (0 for the first), or say there is no such tab.
    fn go_to_number(&mut self, n: usize) {
        if n < self.tabs.len() {
            self.go_to(n);
        } else {
            let label = self.keys.label(Action::NewTab);
            self.app().flash(format!("there is no tab {}; {label} opens one", n + 1));
        }
    }

    /// Open a tab and bring it to the front. It starts where the tab in front is working.
    async fn new_tab(&mut self) {
        let cwd = self.app().session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| self.app().cwd.clone());
        match self.open(cwd).await {
            Ok(index) => self.go_to(index),
            Err(e) => self.app().error(format!("could not open a tab: {e:#}")),
        }
    }

    fn close_tab(&mut self) {
        if !self.close(self.active) {
            self.only_tab();
        }
    }

    fn only_tab(&mut self) {
        let quit = self.keys.label(Action::Quit);
        self.app().flash(format!("this is the only tab; {quit} leaves narsil"));
    }

    /// Open the window that asks whether to close the tab with id `id`.
    fn ask_close(&mut self, id: u64) {
        if self.tabs.len() <= 1 {
            return self.only_tab();
        }
        self.closing = Some(Closing { id, window: Rect::default(), close: Rect::default(), keep: Rect::default() });
        self.dirty = true;
    }

    /// Answer the close-a-tab window: close the tab, or keep it.
    fn answer_close(&mut self, close: bool) {
        self.dirty = true;
        if let Some(closing) = self.closing.take()
            && close
            && let Some(index) = self.tabs.iter().position(|(id, _)| *id == closing.id)
            && !self.close(index)
        {
            self.only_tab();
        }
    }

    /// Close the tab at `index`. Whatever its session is doing carries on in the
    /// daemon. Returns false when it was the last one.
    fn close(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        let (_, closed) = self.tabs.remove(index);
        let left = closed.session.as_ref().map(|s| {
            let working = if closed.run_state == "running" { ", still working" } else { "" };
            format!("closed {}{working}: /resume {} reopens it", first_line(&s.title, 30), s.id)
        });
        if index < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.go_to(self.active);
        if let Some(text) = left {
            self.app().flash(text);
        }
        true
    }

    async fn on_term(&mut self, ev: TermEvent) {
        if let TermEvent::Mouse(m) = &ev {
            // The close-a-tab window takes every click while it is open: its buttons answer it,
            // a click outside it keeps the tab.
            if let Some(closing) = &self.closing {
                if m.kind == MouseEventKind::Down(MouseButton::Left) {
                    let at = Position { x: m.column, y: m.row };
                    if closing.close.contains(at) {
                        self.answer_close(true);
                    } else if closing.keep.contains(at) || !closing.window.contains(at) {
                        self.answer_close(false);
                    }
                }
                return;
            }
            // A click on the tab bar: a tab goes to it, the "+" opens one, and a right click on a
            // tab asks to close it. The bar is the window's, so a tab never sees clicks on it.
            if self.keys_window.is_none()
                && let Some((row, regions)) = &self.bar
                && m.row == *row
            {
                if let MouseEventKind::Down(button) = m.kind
                    && let Some(hit) = bar_hit(regions, m.column)
                {
                    match bar_press(hit, button) {
                        Some(BarPress::Go(i)) => self.go_to(i),
                        Some(BarPress::New) => self.new_tab().await,
                        Some(BarPress::Close(i)) => {
                            if let Some((id, _)) = self.tabs.get(i) {
                                let id = *id;
                                self.ask_close(id);
                            }
                        }
                        None => {}
                    }
                }
                return;
            }
        }
        if let TermEvent::Key(key) = &ev {
            if key.kind == KeyEventKind::Release {
                return;
            }
            self.dirty = true;
            if self.closing.is_some() {
                self.answer_close(matches!(key.code, KeyCode::Char('y') | KeyCode::Enter));
                return;
            }
            if let Some(scroll) = &mut self.keys_window {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                    KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                    KeyCode::PageDown | KeyCode::Char(' ') => *scroll += 10,
                    _ => self.keys_window = None,
                }
                return;
            }
            if self.going.take().is_some() {
                // The key after "go to tab". Plain keys, so no terminal can have taken them.
                let app = self.app();
                app.flash = None;
                app.dirty = true;
                match key.code {
                    KeyCode::Char(c @ '1'..='9') => self.go_to_number(c as usize - '1' as usize),
                    KeyCode::Right | KeyCode::Char('n') => self.go_to((self.active + 1) % self.tabs.len()),
                    KeyCode::Left | KeyCode::Char('p') => self.go_to((self.active + self.tabs.len() - 1) % self.tabs.len()),
                    KeyCode::Char('t') => self.new_tab().await,
                    KeyCode::Char('w') => self.close_tab(),
                    // Anything else calls it off.
                    _ => {}
                }
                return;
            }
            if let Some(n) = self.keys.tab_number(key) {
                self.go_to_number(n);
                return;
            }
            match self.keys.action(key) {
                Some(Action::GotoTab) => {
                    self.going = Some(Instant::now());
                    self.app().flash("go to tab: 1–9 · ←/→ previous/next · t new · w close · any other key cancels");
                    return;
                }
                Some(Action::NewTab) => return self.new_tab().await,
                Some(Action::CloseTab) => return self.close_tab(),
                Some(Action::NextTab) => return self.go_to((self.active + 1) % self.tabs.len()),
                Some(Action::PrevTab) => return self.go_to((self.active + self.tabs.len() - 1) % self.tabs.len()),
                Some(Action::Keys) => {
                    self.keys_window = Some(0);
                    return;
                }
                _ => {}
            }
        }
        self.app().on_term(ev).await;
        if std::mem::take(&mut self.app().want_keys) {
            self.keys_window = Some(0);
            self.dirty = true;
        }
        if std::mem::take(&mut self.app().want_restart) {
            self.restart_daemon().await;
        }
    }

    async fn run_loop(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        mut pushes: mpsc::UnboundedReceiver<Tagged<Option<Envelope>>>,
        mut background: mpsc::UnboundedReceiver<Tagged<Bg>>,
    ) -> Result<()> {
        let mut term_events = EventStream::new();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        // Drawn far more often, but only while the quick bar slides out.
        let mut frames = tokio::time::interval(Duration::from_millis(16));
        frames.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if std::mem::take(&mut self.app().want_setup) {
                // The terminal is the setup's while it asks: nothing here reads the keys meanwhile.
                drop(term_events);
                self.setup_again(terminal).await;
                term_events = EventStream::new();
            }
            if self.dirty || self.app().dirty {
                let started = Instant::now();
                terminal.draw(|f| self.draw(f))?;
                self.dirty = false;
                let width = terminal.size().map(|s| s.width).ok();
                let app = self.app();
                app.dirty = false;
                let ms = started.elapsed().as_millis() as u64;
                app.frame_ms = (ms, app.frame_ms.1.max(ms));
                app.last_width = width.unwrap_or(app.last_width);
                if ms > 50 {
                    // A slow frame makes typing feel laggy; worth knowing which view caused it.
                    tracing::warn!(session = app.session.as_ref().map(|s| s.id.as_str()).unwrap_or(""), ms, entries = app.entries.len(), "slow frame");
                }
            }
            tokio::select! {
                ev = term_events.next() => match ev {
                    Some(Ok(ev)) => self.on_term(ev).await,
                    Some(Err(e)) => return Err(e.into()),
                    None => break,
                },
                Some((id, env)) = pushes.recv() => {
                    let mut next = Some((id, env));
                    while let Some((id, env)) = next {
                        // `id` is a connection's number: the tab that holds that connection now.
                        let front = self.tabs[self.active].0;
                        match (self.tabs.iter_mut().find(|(_, app)| app.conn_id == id), env) {
                            (Some((tab, app)), Some(env)) => {
                                let was = app.run_state.clone();
                                app.on_push(env);
                                // A run that ends behind another tab leaves a mark on its tab.
                                if *tab != front && was == "running" && app.run_state != "running" {
                                    app.unseen = true;
                                }
                            }
                            (Some(_), None) => bail!("lost the connection to the narsil daemon (sessions are safe; reopen with `narsil -c`)"),
                            // A tab that has been closed, or a connection a tab has since replaced.
                            (None, _) => {}
                        }
                        // What happens in any tab can change the tab bar.
                        self.dirty = true;
                        next = pushes.try_recv().ok();
                    }
                }
                _ = frames.tick(), if self.app().sliding() || self.app().quick_second.is_some() => {
                    let app = self.app();
                    app.second_tap_due();
                    app.dirty = true;
                }
                Some((id, msg)) = background.recv() => {
                    if let Some((_, app)) = self.tabs.iter_mut().find(|(tab, _)| *tab == id) {
                        app.on_background(msg).await;
                    }
                    self.dirty = true;
                }
                _ = tick.tick() => {
                    for (_, app) in &mut self.tabs {
                        app.on_tick();
                    }
                    // The activity visualiser moves in the tab on screen only,
                    // and only that tab reads the cluster for its strip or window.
                    self.app().poll_viz();
                    self.app().poll_k8s();
                    self.app().poll_phones();
                    // "Go to tab" does not wait for ever: its hint is gone after a few seconds.
                    if self.going.is_some_and(|at| at.elapsed() > Duration::from_secs(4)) {
                        self.going = None;
                        let app = self.app();
                        app.flash = None;
                        app.dirty = true;
                    }
                    // A spinner in the tab bar, for work going on behind the tab in front.
                    if self.bar.is_some() && self.tabs.iter().any(|(_, a)| a.run_state == "running") {
                        self.dirty = true;
                    }
                }
            }
            if self.app().quit {
                break;
            }
        }
        Ok(())
    }

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        // With the mouse on, the bar is always there: its "+" is how a click opens the second tab.
        let below = if self.tabs.len() > 1 || self.cfg.tui.mouse {
            let [bar, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(4)]).areas(area);
            self.draw_bar(f, bar);
            rest
        } else {
            self.bar = None;
            area
        };
        self.app().draw(f, below);
        self.draw_keys(f, area);
        self.draw_closing(f, area);
        // Last of all, the theme is laid over what has been drawn: every part of the
        // interface follows it without knowing there is one.
        theme::paint(f.buffer_mut());
    }

    fn draw_keys(&mut self, f: &mut Frame, area: Rect) {
        if let Some(scroll) = self.keys_window {
            let lines = self.keys.listing();
            let w = area.width.saturating_sub(6).clamp(20, 104).min(area.width);
            let h = (lines.len() as u16 + 2).min(area.height.saturating_sub(2)).max(5).min(area.height);
            let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
            let block = UiBlock::bordered()
                .border_style(Style::new().fg(Color::LightBlue))
                .title(" keys ")
                .title_bottom(" up/down scroll · any other key closes · rebind under [keys] in config.toml ");
            let room = block.inner(rect).height as usize;
            let scroll = scroll.min(lines.len().saturating_sub(room));
            self.keys_window = Some(scroll);
            let heading = Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD);
            let shown: Vec<Line> = lines
                .iter()
                .skip(scroll)
                .take(room)
                // Section names are the short lines that start at the margin.
                .map(|l| if !l.starts_with(' ') && !l.is_empty() && l.len() < 20 { Line::styled(format!(" {l}"), heading) } else { Line::raw(format!(" {l}")) })
                .collect();
            f.render_widget(Clear, rect);
            f.render_widget(Paragraph::new(shown).block(block), rect);
        }
    }

    /// The window asking whether to close a tab, when it is open.
    fn draw_closing(&mut self, f: &mut Frame, area: Rect) {
        let Some(id) = self.closing.as_ref().map(|c| c.id) else { return };
        let Some(index) = self.tabs.iter().position(|(t, _)| *t == id) else {
            // The tab went some other way meanwhile.
            self.closing = None;
            return;
        };
        let app = &self.tabs[index].1;
        let mut text = vec![match &app.session {
            Some(s) if !s.title.is_empty() => format!("Close tab {}, {}?", index + 1, first_line(&s.title, 40)),
            _ => format!("Close tab {}?", index + 1),
        }];
        if let Some(s) = &app.session {
            let working = if app.run_state == "running" { " and goes on working" } else { "" };
            text.push(format!("Its session stays in the daemon{working}: /resume {} reopens it.", s.id));
        }
        let (window, close, keep) = lay_closing(area, &text);
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(" close tab ")
            .title_bottom(" y or enter closes · any other key keeps it ");
        let inner = block.inner(window);
        f.render_widget(Clear, window);
        f.render_widget(block, window);
        let text_area = Rect { height: inner.height.saturating_sub(2), ..inner };
        let lines: Vec<Line> = text.into_iter().map(Line::raw).collect();
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), text_area.inner(Margin { horizontal: 1, vertical: 0 }));
        f.render_widget(Paragraph::new(CLOSE_BUTTON).style(Style::new().fg(Color::Black).bg(Color::LightRed).add_modifier(Modifier::BOLD)), close);
        f.render_widget(Paragraph::new(KEEP_BUTTON).style(Style::new().fg(Color::Black).bg(Color::Gray)), keep);
        self.closing = Some(Closing { id, window, close, keep });
    }

    /// One line of tabs: number, title, and a mark for what needs knowing
    /// about a tab that is not in front.
    fn draw_bar(&mut self, f: &mut Frame, area: Rect) {
        let each = (area.width as usize / self.tabs.len().max(1)).clamp(10, 28);
        let mut labels = Vec::new();
        // The tab on screen is the one that asks which phones are connected.
        let phones = self.tabs[self.active].1.phones.clone();
        for (i, (_, app)) in self.tabs.iter().enumerate() {
            let title = match &app.session {
                Some(s) if !s.title.is_empty() => s.title.clone(),
                Some(_) => "untitled".to_string(),
                None => "new".to_string(),
            };
            let mark = if !app.approvals.is_empty() {
                " !".to_string()
            } else if app.run_state == "running" {
                format!(" {}", SPINNER[app.spin % SPINNER.len()])
            } else if app.unseen {
                " •".to_string()
            } else {
                String::new()
            };
            // A phone is in this tab's session: said before anything else of it.
            let mark = if app.phone_here(&phones) { format!(" {}{mark}", render::PHONE_MARK) } else { mark };
            let label = format!(" {} {}{mark} ", i + 1, first_line(&title, each.saturating_sub(6)));
            let style = if i == self.active {
                Style::new().fg(Color::Black).bg(Color::LightBlue).add_modifier(Modifier::BOLD)
            } else if !app.approvals.is_empty() {
                Style::new().fg(Color::Yellow)
            } else {
                Style::new().fg(Color::DarkGray)
            };
            labels.push((label, style));
        }
        let hint = format!(
            " {} then 1–9 · {} new · {} keys",
            self.keys.label(Action::GotoTab),
            self.keys.label(Action::NewTab),
            self.keys.label(Action::Keys)
        );
        let (spans, regions) = lay_bar(labels, self.cfg.tui.mouse, hint, area.x, area.width);
        self.bar = Some((area.y, regions));
        f.render_widget(Paragraph::new(Line::from(spans)), area);
    }
}

/// Whether `name` is one of narsil's own slash commands, which a pack may not take.
pub fn builtin_command(name: &str) -> bool {
    complete::builtin(name)
}

pub async fn run(paths: Paths, cfg: Config, opts: Opts) -> Result<()> {
    let store = Store::open(&paths.db_file())?;
    // The packs' commands, beside narsil's own, for as long as this TUI runs.
    let packs = crate::pack::load(&paths);
    complete::add_packs(&packs);
    quick::add_packs(&packs);
    let keys = Arc::new(KeyMap::from_config(&cfg.keys));
    let (push_tx, pushes) = mpsc::unbounded_channel();
    let (bg_tx, background) = mpsc::unbounded_channel();
    let mut tabs = Tabs {
        tabs: Vec::new(),
        active: 0,
        next_id: 1,
        next_conn: 1,
        keys: keys.clone(),
        keys_window: None,
        going: None,
        paths,
        cfg,
        store,
        push_tx,
        bg_tx,
        dirty: true,
        bar: None,
        closing: None,
    };
    tabs.open(opts.cwd.clone()).await?;
    let app = tabs.app();
    // Resolve the starting session before taking over the terminal, so that
    // a bad id is an ordinary error message.
    if let Some(id) = &opts.session {
        app.attach(id).await?;
    } else if opts.cont {
        let recent = app.store.list_sessions(false, 300)?.into_iter().find(|s| s.cwd == opts.cwd);
        match recent {
            Some(s) => app.attach(&s.id).await?,
            None => app.flash("no earlier session in this directory; starting a new one"),
        }
    } else if opts.pick {
        app.open_sessions();
    }
    if let Some(problem) = keys.problems.first() {
        app.flash(problem.clone());
    }
    // The kubeconfig context chosen last time, if it is still there to choose.
    #[cfg(feature = "k8s")]
    if !app.cfg.tui.kube_context.trim().is_empty() {
        match crate::k8s::resolve(&app.cfg.tui.kube_context) {
            Ok(choice) => crate::k8s::choose(choice),
            Err(why) => app.flash(format!("{why}; reading the cluster through the kubeconfig's own context")),
        }
    }
    if !theme::set(&app.cfg.tui.theme) {
        app.flash(format!("there is no theme called {:?}: /theme lists them", app.cfg.tui.theme));
    }
    // An upgrade does nothing until the daemon is restarted: say so, where it will be seen.
    if let Ok(status) = app.conn.call(Command::Status).await {
        if let Some(warning) = crate::service::outdated(&status) {
            app.note(warning);
        }
    }

    let mut terminal = ratatui::init();
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    if tabs.cfg.tui.mouse {
        let _ = execute!(std::io::stdout(), EnableMouseCapture);
    }
    let result = tabs.run_loop(&mut terminal, pushes, background).await;
    let _ = execute!(std::io::stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
    for (_, app) in &tabs.tabs {
        if let Some(s) = &app.session {
            let working = if app.run_state == "running" { " (still working in the background)" } else { "" };
            println!("session {}{working}: narsil resume {}", s.id, s.id);
        }
    }
    result
}

/// How many visual lines of the input are scrolled off the top, so the cursor stays in view.
fn input_scroll(cursor_row: usize, input_h: u16) -> usize {
    let room = input_h.saturating_sub(2) as usize;
    cursor_row.saturating_sub(room.saturating_sub(1))
}

/// Cut a line to `max` characters, keeping the tail marked.
fn clip_width(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

/// The input line, with each paste chip and each `[image]` chip drawn as a box.
fn chip_spans(text: &str) -> Vec<Span<'static>> {
    let chip = Style::new().fg(Color::Black).bg(Color::Cyan);
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some(start) = next_chip(rest) {
        let after = &rest[start..];
        let Some(end) = chip_len(after) else { break };
        if start > 0 {
            spans.push(Span::raw(rest[..start].to_string()));
        }
        spans.push(Span::styled(after[..end].to_string(), chip));
        rest = &after[end..];
    }
    if !rest.is_empty() || spans.is_empty() {
        spans.push(Span::raw(rest.to_string()));
    }
    spans
}

/// Where the next chip starts, if the line has one. A dropped file's mark is
/// `[image: path]`, which is not the chip `[image]`.
fn next_chip(s: &str) -> Option<usize> {
    match (s.find("[pasted "), s.find("[image]")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Byte length of a chip at the start of `s`, if that is what it is.
fn chip_len(s: &str) -> Option<usize> {
    if s.starts_with("[image]") {
        return Some("[image]".len());
    }
    let rest = s.strip_prefix("[pasted ")?;
    let (num, tail) = rest.split_once(' ')?;
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let word = if num == "1" && tail.starts_with("line]") { "line]" } else if tail.starts_with("lines]") { "lines]" } else { return None };
    Some("[pasted ".len() + num.len() + 1 + word.len())
}

/// The path a copied-image chip holds: the inside of its mark.
fn image_chip_path(mark: &str) -> &str {
    mark.strip_prefix("[image: ").and_then(|s| s.strip_suffix(']')).unwrap_or(mark)
}

/// The conversation on screen is where the shared folding (`crate::view`) puts its items.
impl crate::view::Transcript for App {
    fn push(&mut self, item: Item) {
        App::push(self, item);
    }

    fn with_tool(&mut self, id: &str, change: &mut dyn FnMut(&mut Item)) -> bool {
        let Some(e) = self.tool_entry(id) else { return false };
        change(&mut e.item);
        e.touch();
        true
    }

    fn claim_shell(&mut self, command: &str, msg: i64) -> bool {
        let mine = self.entries.iter_mut().rev().find(|e| e.msg_id == 0 && matches!(&e.item, Item::Shell { command: c, .. } if c == command));
        mine.map(|e| e.msg_id = msg).is_some()
    }

    fn milestone(&mut self, text: String, msg: i64, call: &str) {
        self.milestones.push((text, msg, call.to_string()));
    }

    fn unmilestone(&mut self, call: &str) {
        self.milestones.retain(|(_, _, c)| c != call);
    }
}

impl App {
    fn new(paths: Paths, cfg: Config, store: Store, cwd: String, conn: Conn, bg_tx: mpsc::UnboundedSender<Bg>, keys: Arc<KeyMap>) -> App {
        let history = store.history_recent(500).unwrap_or_default();
        let mut app = App {
            show_thinking: cfg.tui.show_thinking,
            paths,
            cfg,
            conn: Arc::new(conn),
            store,
            local_dir: match crate::remote::is_remote(&cwd) {
                true => std::env::current_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_else(|_| home().to_string_lossy().into_owned()),
                false => cwd.clone(),
            },
            cwd,
            session: None,
            goal: None,
            goals: Vec::new(),
            work: Overview { items: Vec::new() },
            work_anchors: Default::default(),
            work_owners: Default::default(),
            milestones: Vec::new(),
            agents: Vec::new(),
            back_to: None,
            panel_visible: false,
            panel_hidden: false,
            viz: viz::Viz::new(),
            panel_focus: false,
            panel_sel: 0,
            panel_objective: 0,
            jump: None,
            cur_msg: 0,
            entries: Vec::new(),
            last_msg_id: 0,
            stream: String::new(),
            stream_thinking: String::new(),
            input: InputBox::new(history),
            scroll: 0,
            view_h: 20,
            copy_hits: Vec::new(),
            prompt_hits: Vec::new(),
            text_at: Rect::default(),
            text_top: 0,
            select: None,
            presses: None,
            k8s_hits: Vec::new(),
            k8s_strip: None,
            k8s_strip_at: None,
            kube_at: (Rect::default(), 0),
            doctor_runs: 0,
            quick: None,
            quick_at: Rect::default(),
            quick_tabs: Vec::new(),
            quick_recent: Vec::new(),
            quick_models: None,
            quick_theme: None,
            drawn: (0, 0),
            quick_tab: Rect::default(),
            quick_since: Instant::now(),
            quick_slide: quick::SLIDE,
            quick_raw: None,
            quick_key: None,
            clock: Duration::ZERO,
            slashes: quick::Slashes::default(),
            quick_second: None,
            k8s_no_config: false,
            run_state: "idle".into(),
            overlay: Overlay::None,
            approvals: VecDeque::new(),
            expanded: false,
            spin: 0,
            frame_ms: (0, 0),
            last_width: 120,
            dirty: true,
            quit: false,
            flash: None,
            last_ctrl_c: None,
            shells: Vec::new(),
            shell_count: 0,
            recorder: None,
            transcribing: false,
            pending_mode: None,
            pending_model: None,
            completing: None,
            live_view: None,
            meter: crate::usage::Tokens::default(),
            open_request: 0,
            past_receipts: None,
            files_visible: false,
            files_focus: false,
            files_sel: 0,
            files_folds: Default::default(),
            files_rows: Vec::new(),
            files_read: None,
            files_scanned: None,
            files_on_disk: Default::default(),
            files_last: false,
            files_root: String::new(),
            files_side: FilesSide::Tree,
            vault_notes: Vec::new(),
            vault_sel: 0,
            vault_notes_asked: None,
            vault_notes_root: std::path::PathBuf::new(),
            vault_search: String::new(),
            objective_cleared: None,
            work_cleared: Default::default(),
            work_hidden: Default::default(),
            logs: None,
            trace: None,
            budget_asked: Default::default(),
            vault: None,
            vault_asked: Instant::now(),
            vault_inside_said: false,
            bg_tx,
            keys,
            want_keys: false,
            want_restart: false,
            phones: Vec::new(),
            phones_asked: None,
            want_setup: false,
            conn_id: 0,
            file_view: None,
            text_gg: false,
            text_body: 0,
            unseen: false,
            input_at: Rect::default(),
            input_scroll: 0,
            mouse_at: None,
            preview_marker: None,
        };
        app.check_vault();
        // Work still unfinished in this directory shows at once, before any session is open.
        let here = crate::work::load(&app.store, Some(&app.project())).unwrap_or_default();
        app.set_work(here);
        app
    }

    /// See whether the Obsidian vault is there, for the status line and for
    /// marking what touches it. The answer comes back as `Bg::Vault`.
    fn check_vault(&mut self) {
        let set = self.cfg.obsidian.vault.trim();
        render::set_vault(&if set.is_empty() { String::new() } else { crate::util::expand_tilde(set).to_string_lossy().into_owned() });
        if set.is_empty() && self.vault.take().is_some() {
            self.dirty = true;
        }
        self.look_at_vault(false);
    }

    /// Ask after the vault on another thread. `full` also finds the drive it is on and knocks
    /// at the machine that serves it, which is what /vault shows.
    fn look_at_vault(&mut self, full: bool) {
        self.vault_asked = Instant::now();
        let set = self.cfg.obsidian.vault.trim();
        if set.is_empty() {
            return;
        }
        let root = crate::util::expand_tilde(set);
        let tx = self.bg_tx.clone();
        tokio::task::spawn_blocking(move || {
            let link = if full {
                crate::obsidian::Link::look(&root)
            } else {
                crate::obsidian::Link { there: crate::obsidian::Vault::present(&root), ..Default::default() }
            };
            // Its resolved form too, while off the thread that draws, and only of a vault that answered.
            let real = link.there.then(|| std::fs::canonicalize(&root).ok()).flatten();
            let _ = tx.send(Bg::Vault { root, link, full, real });
        });
    }

    /// What was found when the vault was asked after.
    fn vault_seen(&mut self, root: std::path::PathBuf, link: crate::obsidian::Link, full: bool) {
        let set = self.cfg.obsidian.vault.trim();
        if set.is_empty() || crate::util::expand_tilde(set) != root {
            return; // an answer about a vault that is no longer the one set
        }
        if self.vault.map(|(there, _)| there) != Some(link.there) {
            self.dirty = true;
        }
        self.vault = Some((link.there, Instant::now()));
        if link.there && !std::mem::replace(&mut self.vault_inside_said, true) {
            if let Some(inner) = crate::obsidian::Vault::open(&self.cfg).and_then(|v| v.vault_inside()) {
                self.note(format!(
                    "obsidian: [obsidian] vault names the folder above your vault; the vault itself is {}. `narsil doctor` says more.",
                    inner.display()
                ));
            }
        }
        if let (true, Overlay::Vault(view)) = (full, &mut self.overlay) {
            view.link = Some(link);
            self.dirty = true;
        }
    }

    fn open_mcp(&mut self) {
        self.overlay = Overlay::Mcp(mcp::McpView::new());
        self.poll_mcp();
    }

    /// The host the session on screen works on over SSH; None on this machine.
    fn on_host(&self) -> Option<String> {
        crate::remote::split(&self.here()).map(|(host, _)| host.to_string())
    }

    fn open_ssh(&mut self) {
        // What is in the file now, not what this window read when it started.
        if let Ok(cfg) = Config::load(&self.paths) {
            self.cfg = cfg;
        }
        // The directory on this machine as the header would write it, from the home directory.
        let home = home().to_string_lossy().into_owned();
        let local = match self.local_dir.strip_prefix(&home) {
            Some(rest) if home != "/" && (rest.is_empty() || rest.starts_with('/')) => format!("~{rest}"),
            _ => self.local_dir.clone(),
        };
        self.overlay = Overlay::Ssh(ssh::SshView::new(&self.here(), &local, self.cfg.ssh.hosts.clone()));
        self.ask_ssh(Command::SshHosts, SshAsked::Hosts(None));
    }

    /// Send the daemon an SSH command off the UI thread; its answer comes back as `Bg::Ssh`.
    fn ask_ssh(&self, cmd: Command, asked: SshAsked) {
        let tx = self.bg_tx.clone();
        let conn = self.conn.clone();
        tokio::spawn(async move {
            let result = conn.call(cmd).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Bg::Ssh { asked, result });
        });
    }

    /// Reach a host through the daemon, to move the session there (`go`) or to say what is there.
    fn reach_host(&self, host: &str, dir: &str, go: bool) {
        let cmd = Command::SshOpen { host: host.to_string(), dir: dir.to_string(), auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default() };
        self.ask_ssh(cmd, SshAsked::Open { host: host.to_string(), go });
    }

    /// Put the session on screen in another place: `host:/dir` as the daemon
    /// found it, or a directory on this machine. With no session yet, the next one starts there.
    async fn enter_place(&mut self, place: &str) -> Result<(), String> {
        let was = self.here();
        match self.sid() {
            Some(sid) => {
                self.conn.call(Command::SetPlace { session: sid.clone(), place: place.to_string() }).await.map_err(|e| format!("{e:#}"))?;
                // Reopen it: the header, the project's work and its anchors all follow the place.
                self.attach(&sid).await.map_err(|e| format!("{e:#}"))?;
            }
            None => {
                self.cwd = place.to_string();
                let here = crate::work::load(&self.store, Some(&self.project())).unwrap_or_default();
                self.set_work(here);
            }
        }
        if !crate::remote::is_remote(&was) {
            self.local_dir = was;
        }
        if let Overlay::Ssh(view) = &mut self.overlay {
            view.moved(place);
        }
        Ok(())
    }

    /// The daemon's answer to something /ssh asked.
    async fn on_ssh(&mut self, asked: SshAsked, result: Result<Value, String>) {
        let said = match (asked, result) {
            (SshAsked::Hosts(done), Ok(v)) => {
                if let Ok(cfg) = Config::load(&self.paths) {
                    self.cfg = cfg;
                }
                if let (Overlay::Ssh(view), Ok(hosts)) = (&mut self.overlay, serde_json::from_value(v)) {
                    view.set(hosts, self.cfg.ssh.hosts.clone());
                }
                done
            }
            (SshAsked::Open { host, go: false }, Ok(v)) => Some(format!("{host} answers: {}", v["says"].as_str().unwrap_or("reached"))),
            (SshAsked::Open { host, go: true }, Ok(v)) => {
                let place = v["place"].as_str().unwrap_or_default().to_string();
                Some(match self.enter_place(&place).await {
                    Ok(()) if self.session.is_some() => format!("{} this session now works on {host}, in {}", crate::remote::MARK, crate::remote::dir_of(&place)),
                    Ok(()) => format!("{} the next session will work on {host}, in {}", crate::remote::MARK, crate::remote::dir_of(&place)),
                    Err(why) => why,
                })
            }
            (_, Err(why)) => Some(why),
        };
        let Some(said) = said else { return };
        match &mut self.overlay {
            Overlay::Ssh(view) => view.said = said,
            _ => self.flash(said),
        }
    }

    /// Bring the session back to this machine, from /ssh.
    async fn come_home(&mut self) {
        let home = self.local_dir.clone();
        let said = match self.enter_place(&home).await {
            Ok(()) => format!("back on this machine, in {home}"),
            Err(why) => why,
        };
        match &mut self.overlay {
            Overlay::Ssh(view) => view.said = said,
            _ => self.flash(said),
        }
    }

    /// Open the /kubenodes window and read the cluster behind kubeconfig, off
    /// the UI thread: its nodes and the accelerators attached to them.
    fn open_k8s(&mut self) {
        // The strip's view, with the cluster as it last read it, becomes the
        // window's; it reads more often while open.
        let mut view = self.k8s_strip.take().unwrap_or_default();
        view.reset();
        view.every = k8sview::EVERY_OPEN;
        let fresh = view.cluster.is_none();
        self.overlay = Overlay::K8s(view);
        if fresh {
            self.read_k8s();
        }
    }

    /// Read the cluster through the kubeconfig context `written` (as /kubeconfig takes it)
    /// from now on, in every tab, and keep the choice in config.toml. The kubeconfig is not
    /// changed: kubectl, and the agent's own shell, go on reading it as they did.
    fn keep_kube(&mut self, written: &str) {
        #[cfg(feature = "k8s")]
        {
            let choice = match crate::k8s::resolve(written) {
                Ok(choice) => choice,
                Err(why) => return self.flash(why),
            };
            let label = crate::k8s::label(choice.as_ref());
            crate::k8s::choose(choice.clone());
            let kept = if choice.is_some() { label.clone() } else { String::new() };
            // Only this setting is changed, in the file as it stands now.
            let saved = Config::load(&self.paths).and_then(|mut cfg| {
                cfg.tui.kube_context = kept.clone();
                cfg.save(&self.paths)
            });
            self.cfg.tui.kube_context = kept;
            // What was read through the other context is no longer the cluster: the strip
            // and the window start again, and a kubeconfig that was not there may be now.
            self.k8s_no_config = false;
            self.k8s_strip = None;
            if matches!(self.overlay, Overlay::K8s(_)) {
                self.overlay = Overlay::None;
                self.open_k8s();
            }
            // The agent's shell follows the choice when it is set to: the daemon reads it afresh.
            let agent = if self.cfg.tui.kube_agent { ", and the agent's kubectl is on it too" } else { "" };
            if saved.is_ok() && self.cfg.tui.kube_agent {
                let (tx, conn) = (self.bg_tx.clone(), self.conn.clone());
                tokio::spawn(async move {
                    if let Err(e) = conn.call(Command::Reload).await {
                        let _ = tx.send(Bg::Done { label: "the agent's shell has not heard of the new context (/reload tells it)".into(), result: Err(format!("{e:#}")) });
                    }
                });
            }
            match saved {
                Ok(()) if choice.is_some() => self.flash(format!("kubeconfig: {label} · /kubenodes shows its nodes{agent}")),
                Ok(()) => self.flash(format!("kubeconfig: auto, the context the kubeconfig itself is on{agent}")),
                Err(e) => self.error(format!("the cluster is read through {label} for now, but that could not be saved: {e:#}")),
            }
        }
        #[cfg(not(feature = "k8s"))]
        {
            let _ = written;
            self.flash(crate::k8s::disabled::NOT_BUILT);
        }
    }

    /// /phone: the narsil app on a phone, as `narsil phone` looks after it. Whatever was asked,
    /// the window says how things stand after it; asked to pair, it shows the code to scan first.
    async fn phone(&mut self, arg: &str) {
        let answer = match crate::phone::asked(&self.conn, arg).await {
            Ok(answer) => answer,
            Err(e) => return self.error(format!("{e:#}")),
        };
        let mut lines = Vec::new();
        if let Some(link) = &answer.link {
            match crate::phone::qr_rows(link) {
                Ok(rows) => lines.extend(rows.into_iter().map(|row| format!("{QR_ROW}{row}"))),
                Err(e) => lines.push(format!("{e:#}")),
            }
            lines.push(String::new());
        }
        if !answer.said.is_empty() {
            lines.extend(wrap(&answer.said, 76));
            lines.push(String::new());
        }
        for (what, command) in &answer.commands {
            lines.push(format!("~ {what}:"));
            lines.push(format!("{COMMAND_ROW}{command}"));
            lines.push(String::new());
        }
        if let Some(link) = &answer.link {
            // Whole, so that it can be copied: the window cuts a line off at its edge.
            let link: Vec<char> = link.chars().collect();
            lines.push("~ Or paste this in the app:".into());
            lines.extend(link.chunks(76).map(|part| part.iter().collect::<String>()));
            lines.push(String::new());
        }
        lines.push(crate::phone::standing(&answer.status));
        let on = answer.status["on"] == true;
        let phones = crate::phone::paired(&answer.status);
        lines.push(String::new());
        lines.push("# Paired".into());
        if phones.is_empty() {
            lines.push("~ None yet.".into());
        }
        lines.extend(phones.iter().map(|(id, name, seen)| format!("{id}  {name}  {seen}")));
        lines.push(String::new());
        lines.push(format!("~ {}", if on { "/phone pair shows a code to scan · /phone forget <phone> · /phone off" } else { "/phone on lets phones connect, over your tailnet · then /phone pair" }));
        self.file_view = None;
        self.overlay = Overlay::Text { title: "phone".into(), lines, scroll: 0 };
    }

    /// Open the /doctor window and look narsil over, off the thread that draws: each check
    /// shows as it is known, the model backends, asked over the network, last.
    fn open_doctor(&mut self) {
        self.doctor_runs += 1;
        let run = self.doctor_runs;
        self.overlay = Overlay::Doctor { checks: Vec::new(), looking: true, run, scroll: 0 };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (bg, paths) = (self.bg_tx.clone(), self.paths.clone());
        tokio::spawn(async move {
            let looking = tokio::spawn(crate::doctor::run(paths, tx));
            while let Some(check) = rx.recv().await {
                let _ = bg.send(Bg::Doctor(run, Some(check)));
            }
            let _ = looking.await;
            let _ = bg.send(Bg::Doctor(run, None));
        });
    }

    /// The /doctor window as lines: how it all stands, then a check a line with its mark,
    /// long ones run on under their own text, and anything more to say of one under it.
    fn doctor_lines(&self, width: usize) -> Vec<Line<'static>> {
        use crate::doctor::Level;
        let Overlay::Doctor { checks, looking, .. } = &self.overlay else { return Vec::new() };
        let (good, _, warn, bad) = crate::doctor::tally(checks);
        let (head, colour) = match (*looking, bad, warn) {
            (true, ..) => (format!("{} looking…", SPINNER[self.spin % SPINNER.len()]), Color::Yellow),
            (false, 0, 0) => (format!("✓ {}: {good} checks passed", crate::doctor::verdict(checks)), Color::Green),
            (false, 0, _) => (format!("! {}", crate::doctor::verdict(checks)), Color::Yellow),
            (false, ..) => (format!("✗ {}", crate::doctor::verdict(checks)), Color::Red),
        };
        let mut lines = vec![Line::styled(format!(" {head}"), Style::new().fg(colour).add_modifier(Modifier::BOLD)), Line::raw("")];
        let dim = Style::new().fg(Color::DarkGray);
        let room = width.saturating_sub(17).max(8);
        for check in checks {
            let (mark, colour) = match check.level {
                Level::Good => ("✓", Color::Green),
                Level::Note => ("·", Color::DarkGray),
                Level::Warn => ("!", Color::Yellow),
                Level::Bad => ("✗", Color::Red),
            };
            // What is wrong is said in its colour; what is well, plainly.
            let said = if matches!(check.level, Level::Warn | Level::Bad) { Style::new().fg(colour) } else { Style::new() };
            for (i, part) in wrap(&check.text, room).into_iter().enumerate() {
                lines.push(match i {
                    0 => Line::from(vec![
                        Span::styled(format!(" {mark} "), Style::new().fg(colour).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{:<12}", check.name), Style::new().add_modifier(Modifier::BOLD)),
                        Span::styled(part, said),
                    ]),
                    _ => Line::styled(format!("{:15}{part}", ""), said),
                });
            }
            for more in &check.more {
                lines.extend(wrap(more, room).into_iter().map(|part| Line::styled(format!("{:15}{part}", ""), dim)));
            }
        }
        lines
    }

    fn draw_doctor(&mut self, f: &mut Frame, area: Rect) {
        let w = area.width.saturating_sub(6).clamp(40, 118).min(area.width);
        let lines = self.doctor_lines(w.saturating_sub(2) as usize);
        let h = (lines.len() as u16 + 3).clamp(8, area.height.saturating_sub(2).max(8)).min(area.height);
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(format!(" doctor: narsil {} on this machine ", env!("CARGO_PKG_VERSION")))
            .title_bottom(" ↑↓ scroll · r look again · esc close ");
        let room = block.inner(rect).height as usize;
        let Overlay::Doctor { scroll, .. } = &mut self.overlay else { return };
        *scroll = (*scroll).min(lines.len().saturating_sub(room));
        let shown: Vec<Line> = lines.into_iter().skip(*scroll).take(room).collect();
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(shown).block(block), rect);
    }

    /// Open the /kubeconfig window: the contexts there are to choose, the one in force under
    /// the cursor.
    fn open_kube(&mut self) {
        #[cfg(feature = "k8s")]
        {
            // What auto comes to is said beside it.
            let own = crate::k8s::own_context().map_or("no kubeconfig to follow".to_string(), |c| format!("now {c}"));
            let auto = crate::k8s::Listed { label: crate::k8s::AUTO.into(), server: "the context the kubeconfig itself is on, as kubectl".into(), file: own };
            let rows: Vec<_> = std::iter::once(auto).chain(crate::k8s::listing().into_iter().filter(|l| l.label != crate::k8s::AUTO)).collect();
            let in_force = crate::k8s::label(crate::k8s::chosen().as_ref());
            let sel = rows.iter().position(|r| r.label == in_force).unwrap_or(0);
            self.overlay = Overlay::Kube { rows, sel };
        }
        #[cfg(not(feature = "k8s"))]
        self.flash(crate::k8s::disabled::NOT_BUILT);
    }

    /// The /kubeconfig window: a context a line, with where it leads and the file it is in;
    /// the one the cluster is read through now is marked.
    fn draw_kube(&mut self, f: &mut Frame, area: Rect) {
        let Overlay::Kube { rows, sel } = &self.overlay else { return };
        let in_force = crate::k8s::label(crate::k8s::chosen().as_ref());
        let name_w = rows.iter().map(|r| r.label.chars().count()).max().unwrap_or(0).clamp(8, 44);
        let server_w = rows.iter().map(|r| r.server.chars().count()).max().unwrap_or(0).min(52);
        let file_w = rows.iter().map(|r| r.file.chars().count()).max().unwrap_or(0);
        let w = ((name_w + server_w + file_w + 12) as u16).clamp(52, 132).min(area.width.saturating_sub(4)).max(30).min(area.width);
        let h = (rows.len() as u16 + 4).min(area.height.saturating_sub(2)).max(6).min(area.height);
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(" kubeconfig: the context the cluster is read through ")
            .title_bottom(" ↑↓ move · enter choose · esc close · the kubeconfig itself is not changed ");
        let inner = block.inner(rect);
        let room = inner.height.saturating_sub(2) as usize;
        let offset = sel.saturating_sub(room.saturating_sub(1));
        let dim = Style::new().fg(Color::DarkGray);
        let mut lines: Vec<Line> = vec![Line::raw("")];
        for (i, row) in rows.iter().enumerate().skip(offset).take(room) {
            let on = i == *sel;
            let name = if on { Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD) } else { Style::new() };
            lines.push(Line::from(vec![
                Span::styled(if on { " ▸ " } else { "   " }, Style::new().fg(Color::LightBlue)),
                Span::styled(if row.label == in_force { "● " } else { "  " }, Style::new().fg(Color::Green)),
                Span::styled(format!("{:<name_w$}  ", first_line(&row.label, name_w)), name),
                Span::styled(format!("{:<server_w$}  ", first_line(&row.server, server_w)), dim),
                Span::styled(row.file.clone(), dim),
            ]));
        }
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(lines).block(block), rect);
        self.kube_at = (Rect { y: inner.y + 1, height: room as u16, ..inner }, offset);
    }

    /// Close the /kubenodes window; its view goes back to the strip, if the
    /// strip is wanted.
    fn close_k8s(&mut self) {
        if let Overlay::K8s(mut view) = std::mem::replace(&mut self.overlay, Overlay::None)
            && self.strip_wanted()
        {
            view.reset();
            view.every = k8sview::EVERY_STRIP;
            self.k8s_strip = Some(view);
        }
    }

    /// Whether the cluster strip belongs in the side panel: `[tui] cluster`
    /// is "on", or "auto" (the default) and there is a kubeconfig to read;
    /// once reading has found no kubeconfig to infer, the strip stays away.
    fn strip_wanted(&self) -> bool {
        if self.k8s_no_config {
            return false;
        }
        match self.cfg.tui.cluster.as_str() {
            "off" => false,
            "on" => true,
            // A context chosen from a file of its own counts, where kubectl would find nothing.
            _ => cfg!(feature = "k8s") && (kubeconfig_exists() || crate::k8s::chosen().is_some()),
        }
    }

    /// The view the cluster is read for: the window's when it is open, else
    /// the strip's.
    fn k8s_view(&mut self) -> Option<&mut k8sview::K8sView> {
        match &mut self.overlay {
            Overlay::K8s(view) => Some(view),
            _ => self.k8s_strip.as_mut(),
        }
    }

    /// Read the cluster again, for the window or the strip; and the open
    /// pod's logs with it, so they follow the pod.
    fn read_k8s(&mut self) {
        #[cfg(feature = "k8s")]
        {
            let tx = self.bg_tx.clone();
            let Some(view) = self.k8s_view() else { return };
            view.loading = true;
            tokio::spawn(async move {
                let result = crate::k8s::cluster().await;
                let _ = tx.send(Bg::K8s(result));
            });
            self.read_k8s_logs();
        }
        #[cfg(not(feature = "k8s"))]
        if let Some(view) = self.k8s_view() {
            view.failed(crate::k8s::disabled::NOT_BUILT.into());
        }
    }

    /// Read the logs the open pod wants, if a pod is open.
    fn read_k8s_logs(&mut self) {
        let Overlay::K8s(view) = &mut self.overlay else { return };
        let Some(key) = view.want_logs() else { return };
        #[cfg(feature = "k8s")]
        {
            let tx = self.bg_tx.clone();
            tokio::spawn(async move {
                let result = crate::k8s::logs(&key).await.map_err(|e| format!("{e:#}").lines().next().unwrap_or("").to_string());
                let _ = tx.send(Bg::K8sLogs(key, result));
            });
        }
        #[cfg(not(feature = "k8s"))]
        view.got_logs(key, Err(crate::k8s::disabled::NOT_BUILT.into()));
    }

    /// Ask the daemon how the MCP servers stand, if /mcp is open and it is time.
    fn poll_mcp(&mut self) {
        if let Overlay::Mcp(view) = &mut self.overlay
            && view.due()
        {
            self.ask_mcp(Command::McpServers, None);
        }
    }

    /// Read the cluster again, if /kubenodes is open and some seconds have
    /// passed since the last read: the window follows the cluster as it
    /// changes, not only when asked.
    fn poll_k8s(&mut self) {
        // The strip comes and goes with the setting, and is read only while
        // it can be seen.
        let wanted = self.strip_wanted();
        if !wanted {
            self.k8s_strip = None;
        } else if self.k8s_strip.is_none() && !matches!(self.overlay, Overlay::K8s(_)) {
            let mut view = k8sview::K8sView::new();
            view.every = k8sview::EVERY_STRIP;
            self.k8s_strip = Some(view);
        }
        let open = matches!(self.overlay, Overlay::K8s(_));
        if !open && !(self.panel_visible && self.k8s_strip_at.is_some()) {
            return;
        }
        if self.k8s_view().is_some_and(|v| v.due()) {
            self.read_k8s();
            self.dirty = true;
        }
    }

    /// Ask the daemon, every few seconds, which phones are connected and where each is. The
    /// tab on screen asks, and the tab bar marks the others by what it was told.
    fn poll_phones(&mut self) {
        if self.phones_asked.is_some_and(|at| at.elapsed() < PHONES_EVERY) {
            return;
        }
        self.phones_asked = Some(Instant::now());
        let tx = self.bg_tx.clone();
        let conn = self.conn.clone();
        tokio::spawn(async move {
            let Ok(status) = conn.call(Command::Status).await else { return };
            let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
            let here = status["phones"].as_array().map(|all| all.iter().map(|p| PhoneHere { name: text(&p["name"]), session: text(&p["session"]), root: text(&p["root"]) }).collect());
            let _ = tx.send(Bg::Phones(here.unwrap_or_default()));
        });
    }

    /// Whether a phone is in the session this tab shows, or in one of its tree.
    fn phone_here(&self, phones: &[PhoneHere]) -> bool {
        self.session.as_ref().is_some_and(|s| phones.iter().any(|p| !p.session.is_empty() && (p.session == s.id || p.root == s.root_id)))
    }

    /// Move the activity visualiser on a tick, and ask the daemon for counts
    /// when they are due: only while the panel it is in is on screen (the
    /// caller ticks only the tab that is).
    fn poll_viz(&mut self) {
        if !self.panel_visible {
            return;
        }
        self.viz.step();
        self.dirty = true;
        for (live, cmd) in self.viz.due() {
            let tx = self.bg_tx.clone();
            let conn = self.conn.clone();
            tokio::spawn(async move {
                let result = conn.call(cmd).await.map_err(|e| format!("{e:#}"));
                let _ = tx.send(Bg::Viz { live, result });
            });
        }
    }

    /// Send the daemon an MCP command off the UI thread; its answer comes back as `Bg::Mcp`.
    fn ask_mcp(&self, cmd: Command, done: Option<String>) {
        let tx = self.bg_tx.clone();
        let conn = self.conn.clone();
        tokio::spawn(async move {
            let result = conn.call(cmd).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Bg::Mcp { result, done });
        });
    }

    fn open_vault(&mut self) {
        self.overlay = Overlay::Vault(vault::VaultView::new(self.cfg.obsidian.clone(), crate::obsidian::known_vaults()));
        self.look_at_vault(true);
    }

    fn open_config(&mut self) {
        // What is in the file now, not what this window read when it started.
        if let Ok(cfg) = Config::load(&self.paths) {
            self.cfg = cfg;
        }
        self.overlay = Overlay::Config(settings::ConfigView::new(&self.cfg));
    }

    /// Save what /config changed: in config.toml as it stands now, here, and in the daemon.
    async fn keep_config(&mut self, changes: Vec<(Vec<String>, toml::Value)>) {
        let made = Config::load(&self.paths)
            .map_err(|e| format!("{e:#}"))
            .and_then(|cfg| settings::apply(&cfg, &changes))
            .and_then(|cfg| cfg.save(&self.paths).map(|()| cfg).map_err(|e| format!("{e:#}")));
        let cfg = match made {
            Ok(cfg) => cfg,
            Err(e) => {
                if let Overlay::Config(view) = &mut self.overlay {
                    view.said = format!("not saved: {e}");
                }
                return;
            }
        };
        crate::obsidian::set_wait(cfg.obsidian.timeout_secs);
        theme::set(&cfg.tui.theme);
        self.cfg = cfg;
        self.vault_inside_said = false;
        let reloaded = self.conn.call(Command::Reload).await;
        if let Overlay::Config(view) = &mut self.overlay {
            view.saved();
            if let Err(e) = reloaded {
                view.said = format!("saved to config.toml, but the daemon has not read it (/reload asks again): {e:#}");
            }
        }
        self.check_vault();
        self.dirty = true;
    }

    /// Keep the vault's settings as /vault left them: in config.toml, here, and in the daemon.
    async fn keep_vault(&mut self, obsidian: crate::config::ObsidianConfig) {
        // Only these settings are changed, in the file as it stands now.
        let kept = Config::load(&self.paths).and_then(|mut cfg| {
            cfg.obsidian = obsidian.clone();
            cfg.save(&self.paths)
        });
        crate::obsidian::set_wait(obsidian.timeout_secs);
        self.cfg.obsidian = obsidian;
        self.vault_inside_said = false;
        let said = match kept {
            Err(e) => format!("in force here for now, but could not be saved: {e:#}"),
            Ok(()) => match self.conn.call(Command::Reload).await {
                Ok(_) => "kept in config.toml, and the daemon has read it".to_string(),
                Err(e) => format!("kept in config.toml, but the daemon has not read it (/reload asks again): {e:#}"),
            },
        };
        if let Overlay::Vault(view) = &mut self.overlay {
            view.said = said;
        }
        self.check_vault();
        self.look_at_vault(true);
        self.dirty = true;
    }

    /// Ten times a second: spinners, messages that time out, views that follow a run.
    fn on_tick(&mut self) {
        // A vault on a drive that comes and goes: look again now and then.
        if !self.cfg.obsidian.vault.trim().is_empty() && self.vault_asked.elapsed() > Duration::from_secs(15) {
            self.look_at_vault(false);
        }
        if self.busy() {
            self.spin += 1;
            self.dirty = true;
        }
        self.refresh_files(false);
        self.refresh_vault_notes();
        self.poll_mcp();
        if self.flash.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(5)) {
            self.flash = None;
            self.dirty = true;
        }
        self.refresh_live_view();
        self.refresh_trace();
    }

    fn busy(&self) -> bool {
        self.run_state == "running" || !self.shells.is_empty() || self.shell_typed() || self.transcribing || self.recorder.is_some() || matches!(self.overlay, Overlay::Doctor { looking: true, .. })
    }

    fn flash(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), Instant::now()));
        self.dirty = true;
    }

    fn push(&mut self, item: Item) {
        self.entries.push(Entry::at(item, self.cur_msg));
        self.dirty = true;
    }

    fn note(&mut self, text: impl Into<String>) {
        self.push(Item::Note { text: text.into() });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.push(Item::Error { text: text.into() });
    }

    fn sid(&self) -> Option<String> {
        self.session.as_ref().map(|s| s.id.clone())
    }

    // ---- session plumbing -------------------------------------------------

    fn tool_entry(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().rev().find(|e| matches!(&e.item, Item::Tool { id: i, .. } if i == id))
    }

    /// Whether the session on screen is one a person talks to, not a subagent of one.
    fn at_root(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.id == s.root_id)
    }

    /// Put what a request used under it, in place of any earlier count for the same request
    /// (one that was interrupted and taken up again is still one request).
    fn receipt(&mut self, request: i64) {
        if request == 0 || !self.at_root() {
            return;
        }
        let used = match &self.past_receipts {
            Some(known) => known.get(&request).cloned(),
            None => {
                let root = self.session.as_ref().map(|s| s.root_id.clone()).unwrap_or_default();
                crate::usage::receipts(&self.store, &root).into_iter().find(|(id, _)| *id == request).map(|(_, t)| t)
            }
        };
        let Some(used) = used.filter(|t| t.calls > 0) else { return };
        self.entries.retain(|e| !matches!(&e.item, Item::Receipt { request: r, .. } if *r == request));
        self.push(Item::Receipt { request, text: crate::usage::receipt_line(&used) });
    }

    fn push_message(&mut self, m: &StoredMessage) {
        // Something new asked of the session: the request before it is done, and this is the one in hand.
        let asks = m.role == Role::User
            && m.kind == MsgKind::Message
            && m.blocks.iter().any(|b| matches!(b, Block::Text { .. }))
            && !m.blocks.iter().any(|b| matches!(b, Block::ToolResult { .. }));
        if asks && self.at_root() {
            self.receipt(self.open_request);
            self.open_request = m.id;
        }
        self.last_msg_id = self.last_msg_id.max(m.id);
        self.cur_msg = m.id;
        self.push_message_items(m);
        self.cur_msg = 0;
        self.dirty = true;
    }

    fn push_message_items(&mut self, m: &StoredMessage) {
        crate::view::fold_message(self, m);
        self.dirty = true;
    }

    /// Show a session and follow its live events.
    async fn attach(&mut self, id: &str) -> Result<()> {
        // Subscribe first, then snapshot: an event in between is deduplicated by message id.
        let root = self.conn.call(Command::Attach { id: id.to_string() }).await?;
        let _ = root;
        let v = self.conn.call(Command::SessionGet { id: id.to_string() }).await?;
        let session: Session = serde_json::from_value(v["session"].clone())?;
        let messages: Vec<StoredMessage> = serde_json::from_value(v["messages"].clone())?;
        self.entries.clear();
        self.stream.clear();
        self.stream_thinking.clear();
        self.last_msg_id = 0;
        self.scroll = 0;
        self.milestones.clear();
        self.panel_focus = false;
        self.panel_sel = 0;
        self.panel_objective = 0;
        let work: Vec<WorkItem> = serde_json::from_value(v["work"].clone()).unwrap_or_default();
        self.agents = serde_json::from_value(v["agents"].clone()).unwrap_or_default();
        self.open_request = 0;
        self.past_receipts = Some(crate::usage::receipts(&self.store, &session.root_id).into_iter().collect());
        for m in &messages {
            self.push_message(m);
        }
        if v["running"] != true {
            self.receipt(self.open_request);
        }
        self.past_receipts = None;
        self.meter = crate::usage::totals(&self.store, &session.root_id);
        self.sync_all_spawns();
        self.approvals = serde_json::from_value::<Vec<ApprovalInfo>>(v["approvals"].clone()).unwrap_or_default().into();
        self.goal = serde_json::from_value(v["goal"].clone()).ok();
        self.run_state = if v["running"] == true { "running".into() } else { session.run_state.clone() };
        if self.run_state == "running" && !self.approvals.iter().any(|a| a.session == session.id) {
            // Calls run one at a time, in order: the first of the last turn without a result is in flight.
            let last = self.last_msg_id;
            let in_flight = self.entries.iter_mut().find(|e| {
                e.msg_id == last && matches!(&e.item, Item::Tool { output: None, .. })
            });
            if let Some(e) = in_flight {
                if let Item::Tool { running, .. } = &mut e.item {
                    *running = true;
                }
                e.touch();
            }
        }
        let queued = v["queued"].as_i64().unwrap_or(0);
        if self.run_state == "interrupted" {
            self.note(
                "This session was interrupted mid-task (a crash, or narsil was stopped). /continue picks it up \
                 exactly where it stopped; sending a new message replaces the unfinished step.",
            );
        } else if queued > 0 && self.run_state != "running" {
            self.note(format!("{queued} message(s) queued; /continue to deliver them"));
        }
        if let Some(g) = &self.goal {
            if g.status != "active" && g.status != "completed" {
                self.note(format!("goal is {}: {}", g.status, first_line(&g.note, 200)));
            }
        }
        self.session = Some(session);
        self.set_work(work);
        self.overlay = Overlay::None;
        self.dirty = true;
        Ok(())
    }

    async fn refresh_session(&mut self) {
        let Some(id) = self.sid() else { return };
        if let Ok(v) = self.conn.call(Command::SessionGet { id }).await {
            if let Ok(s) = serde_json::from_value::<Session>(v["session"].clone()) {
                self.session = Some(s);
            }
            self.goal = serde_json::from_value(v["goal"].clone()).ok();
        }
        self.dirty = true;
    }

    // ---- subagents --------------------------------------------------------

    /// The subagents spawned by the session on screen.
    fn my_agents(&self) -> Vec<&AgentInfo> {
        let Some(sid) = self.session.as_ref().map(|s| s.id.as_str()) else { return Vec::new() };
        self.agents.iter().filter(|a| a.parent == sid).collect()
    }

    /// Copy the current state of a spawn call's agents into its transcript entry.
    fn sync_spawn(&mut self, call: &str) {
        let rows: Vec<AgentInfo> = self.agents.iter().filter(|a| a.spawn_call == call).cloned().collect();
        if let Some(e) = self.tool_entry(call) {
            if let Item::Tool { agents, .. } = &mut e.item {
                *agents = rows;
            }
            e.touch();
        }
    }

    fn sync_all_spawns(&mut self) {
        let mut calls: Vec<String> = self.agents.iter().map(|a| a.spawn_call.clone()).collect();
        calls.dedup();
        for call in calls {
            self.sync_spawn(&call);
        }
    }

    /// A subagent's record changed: created, started or finished.
    fn agent_update(&mut self, mut info: AgentInfo) {
        let call = info.spawn_call.clone();
        match self.agents.iter_mut().find(|a| a.id == info.id) {
            Some(a) => {
                if info.state == "running" && info.activity.is_empty() {
                    info.activity = std::mem::take(&mut a.activity);
                }
                *a = info;
            }
            None => self.agents.push(info),
        }
        self.sync_spawn(&call);
    }

    /// Apply a live detail to a subagent; `change` says whether anything changed.
    fn agent_touch(&mut self, id: &str, change: impl FnOnce(&mut AgentInfo) -> bool) {
        let Some(a) = self.agents.iter_mut().find(|a| a.id == id) else { return };
        if change(a) {
            let call = a.spawn_call.clone();
            self.sync_spawn(&call);
        }
    }

    /// The transcript message in which an agent was spawned.
    fn spawn_anchor(&self, call: &str) -> i64 {
        self.entries
            .iter()
            .find(|e| matches!(&e.item, Item::Tool { id, .. } if id == call))
            .map(|e| e.msg_id)
            .filter(|id| *id > 0)
            .unwrap_or(self.last_msg_id)
    }

    /// Show a subagent's own transcript.
    async fn open_agent(&mut self, id: &str) {
        let scrolled = self.scroll > 0 || self.panel_focus;
        let call = self.agents.iter().find(|a| a.id == id).map(|a| a.spawn_call.clone());
        match self.attach(id).await {
            Ok(()) => self.back_to = call.filter(|_| scrolled),
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// Return from a subagent to the session that spawned it.
    async fn back(&mut self) {
        let Some(parent) = self.session.as_ref().and_then(|s| s.parent_id.clone()) else {
            self.flash("this is not a subagent's session");
            return;
        };
        let back_to = self.back_to.take();
        match self.attach(&parent).await {
            Ok(()) => {
                if let Some(call) = back_to {
                    self.jump = Some(self.spawn_anchor(&call));
                }
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn on_push(&mut self, env: Envelope) {
        self.dirty = true;
        if env.root.is_empty() {
            match env.event {
                Event::Goal { goal } => {
                    self.refresh_goals();
                    let mine = self.session.as_ref().is_some_and(|s| s.goal_id.as_deref() == Some(goal.id.as_str()));
                    let line = format!("goal {} is {}{}", goal.id, goal.status, if goal.note.is_empty() { String::new() } else { format!(": {}", first_line(&goal.note, 200)) });
                    if mine {
                        self.note(line);
                        // No finish line, and nothing said yet about how long it may go on (or what
                        // was given has run out): ask, once each time.
                        let unsaid = goal.limit_until == 0 && goal.limit_turn == 0;
                        let ask = goal.open_ended() && unsaid && matches!(goal.status.as_str(), "active" | "paused") && goal.note != "paused by the user";
                        let key = format!("{} {}", goal.id, goal.status);
                        if ask && matches!(self.overlay, Overlay::None) && self.budget_asked.insert(key) {
                            self.overlay = Overlay::Budget { goal: goal.id.clone(), sel: 1 };
                        }
                        self.goal = Some(goal);
                    } else {
                        self.flash(line);
                    }
                }
                Event::Notice { text, .. } => self.flash(text),
                Event::Work { project, items } => {
                    if project == self.project() {
                        self.set_work(items);
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(session) = &self.session else { return };
        if env.root != session.root_id {
            return;
        }
        let sid = session.id.clone();
        if env.session != sid {
            self.on_tree_push(env);
            return;
        }
        match env.event {
            Event::TextDelta { text } => self.stream.push_str(&text),
            Event::ThinkingDelta { text } => self.stream_thinking.push_str(&text),
            Event::StreamReset => {
                self.stream.clear();
                self.stream_thinking.clear();
            }
            Event::Message { msg } => {
                if msg.role == Role::Assistant {
                    self.stream.clear();
                    self.stream_thinking.clear();
                }
                if msg.id > self.last_msg_id {
                    self.push_message(&msg);
                }
            }
            Event::ToolStart { id, name, input } => crate::view::fold_tool_start(self, &id, &name, &input),
            Event::ToolEnd { id, is_error, output } => {
                crate::view::fold_tool_end(self, &id, is_error, output);
                self.files_read = None;
            }
            Event::RunState { state } => {
                if state != "running" {
                    self.stream.clear();
                    self.stream_thinking.clear();
                    for e in &mut self.entries {
                        if let Item::Tool { running, .. } = &mut e.item {
                            if *running {
                                *running = false;
                                e.touch();
                            }
                        }
                    }
                    if state == "idle" && self.run_state == "running" && !self.cfg.voice.speak_command.is_empty() {
                        let last = self.entries.iter().rev().find_map(|e| match &e.item {
                            Item::Assistant { text } => Some(text.clone()),
                            _ => None,
                        });
                        if let Some(text) = last {
                            voice::speak(&self.cfg.voice, text);
                        }
                    }
                }
                let stopped = self.run_state == "running" && state != "running";
                self.run_state = state;
                if stopped {
                    self.receipt(self.open_request);
                    self.refresh_meter();
                }
            }
            Event::Usage { context_tokens, input_tokens, output_tokens } => {
                if let Some(s) = &mut self.session {
                    s.context_tokens = context_tokens;
                    s.input_tokens = input_tokens;
                    s.output_tokens = output_tokens;
                }
                self.refresh_meter();
            }
            Event::Approval { id, tool, summary, asked_by } => {
                self.approvals.push_back(ApprovalInfo { id, session: env.session, agent: env.agent, tool, summary, asked_by });
            }
            Event::ApprovalDone { id } => self.approvals.retain(|a| a.id != id),
            // Work is announced to everyone, not per session; see the top of this function.
            Event::Work { .. } => {}
            Event::Agent { info } => self.agent_update(*info),
            Event::Notice { level, text } => {
                if level == "error" {
                    self.error(text);
                } else {
                    self.note(text);
                }
            }
            Event::SessionChanged => {
                // Model or mode changed elsewhere; fetch the new values.
                let tx = self.bg_tx.clone();
                let conn = self.conn.clone();
                tokio::spawn(async move {
                    let result = conn.call(Command::SessionGet { id: sid }).await.map_err(|e| format!("{e:#}"));
                    let _ = tx.send(Bg::Done { label: "refresh".into(), result });
                });
            }
            // Goals are announced globally, not per session.
            Event::Goal { .. } => {}
        }
    }

    /// Events from other sessions in this tree: the subagents (or, when a
    /// subagent is on screen, its parent and siblings). They never write into
    /// this transcript; they update the agent roster.
    fn on_tree_push(&mut self, env: Envelope) {
        let from = env.session.clone();
        match env.event {
            Event::Agent { info } => self.agent_update(*info),
            Event::ToolStart { name, input, .. } => {
                let doing = format!("{name} {}", crate::tools::summarize_call(&name, &input)).trim().to_string();
                self.agent_touch(&from, |a| {
                    a.calls += 1;
                    a.activity = doing;
                    true
                });
            }
            Event::ToolEnd { .. } => self.agent_touch(&from, |a| {
                let changed = !a.activity.is_empty();
                a.activity.clear();
                changed
            }),
            Event::TextDelta { .. } => self.agent_touch(&from, |a| {
                let changed = a.activity.is_empty();
                if changed {
                    a.activity = "writing…".into();
                }
                changed
            }),
            Event::Usage { input_tokens, output_tokens, .. } => {
                self.refresh_meter();
                self.agent_touch(&from, |a| {
                    a.tokens = input_tokens + output_tokens;
                    false
                })
            }
            Event::Approval { id, tool, summary, asked_by } => {
                let waiting = format!("waiting for your approval: {tool}");
                self.agent_touch(&from, |a| {
                    a.activity = waiting;
                    true
                });
                self.approvals.push_back(ApprovalInfo { id, session: env.session, agent: env.agent, tool, summary, asked_by });
            }
            Event::ApprovalDone { id } => self.approvals.retain(|a| a.id != id),
            Event::Notice { level, text } => {
                // Only this session's own subagents report here, not its parent or siblings.
                let mine = self.my_agents().iter().any(|a| a.id == from);
                let who = env.agent.map(|a| format!("[{a}] ")).unwrap_or_default();
                match (mine, level.as_str()) {
                    (false, _) => {}
                    (true, "error") => self.error(format!("{who}{text}")),
                    (true, _) => self.note(format!("{who}{text}")),
                }
            }
            _ => {}
        }
    }

    async fn on_background(&mut self, msg: Bg) {
        self.dirty = true;
        match msg {
            Bg::Done { label, result } => match (label.as_str(), result) {
                ("refresh", Ok(v)) => {
                    if let Ok(s) = serde_json::from_value::<Session>(v["session"].clone()) {
                        self.session = Some(s);
                    }
                }
                ("refresh", Err(_)) => {}
                (label, Ok(_)) => self.flash(format!("{label}: done")),
                (label, Err(e)) => self.error(format!("{label}: {e}")),
            },
            Bg::Models { result, view } => {
                self.flash = None;
                match result {
                    Ok(v) => self.show_picker(v, view),
                    Err(e) => self.error(format!("could not list models: {e}")),
                }
            }
            Bg::Doctor(run, check) => {
                // Only the asking the open window is waiting on: an earlier one's answers are let go.
                if let Overlay::Doctor { checks, looking, run: wanted, .. } = &mut self.overlay
                    && *wanted == run
                {
                    match check {
                        Some(check) => checks.push(check),
                        None => *looking = false,
                    }
                }
            }
            Bg::QuickModels(result) => {
                let models = match result {
                    Ok(v) => {
                        let all: Vec<ProviderModels> = serde_json::from_value(v["providers"].clone()).unwrap_or_default();
                        all.iter().flat_map(|p| p.models.iter().map(move |m| format!("{}/{m}", p.name))).collect()
                    }
                    Err(e) => {
                        self.flash(format!("could not list models: {e}"));
                        Vec::new()
                    }
                };
                let width = self.quick_at.width.max(1) as usize;
                if let (Some(bar), Some(cmd)) = (&mut self.quick, quick::find("/model")) {
                    bar.arrived(width, cmd, models.clone());
                }
                // Kept for the next time, unless nothing came: then it is asked again.
                if !models.is_empty() {
                    self.quick_models = Some(models);
                }
            }
            Bg::Vault { root, link, full, real } => {
                if let Some(real) = &real {
                    render::set_vault_real(&root.to_string_lossy(), &real.to_string_lossy());
                }
                self.vault_seen(root, link, full)
            }
            Bg::Viz { live, result } => {
                self.viz.got(live, result);
                self.dirty = true;
            }
            Bg::Phones(here) => {
                if here != self.phones {
                    self.phones = here;
                    self.dirty = true;
                }
            }
            Bg::Ssh { asked, result } => self.on_ssh(asked, result).await,
            Bg::Shell { id, result } => self.on_shell(&id, result),
            Bg::Mcp { result, done } => {
                if let Overlay::Mcp(view) = &mut self.overlay {
                    if done.is_none() {
                        view.asking = false;
                    }
                    match result {
                        Ok(v) => {
                            if let Ok(servers) = serde_json::from_value(v) {
                                view.set(servers);
                            }
                            if let Some(done) = done {
                                view.said = done;
                            }
                        }
                        Err(e) => view.said = e,
                    }
                }
            }
            Bg::VaultNotes { root, notes } => {
                // Only an answer about the vault still set is kept.
                if crate::util::expand_tilde(self.cfg.obsidian.vault.trim()) == root {
                    self.vault_notes = notes;
                    self.vault_sel = self.vault_sel.min(self.vault_notes.len().saturating_sub(1));
                    if self.vault_notes.is_empty() && self.files_side == FilesSide::Vault {
                        self.files_side = FilesSide::Tree;
                    }
                }
            }
            Bg::Voice(result) => {
                self.transcribing = false;
                match result {
                    Ok(text) if text.trim().is_empty() => self.flash("heard nothing"),
                    Ok(text) => {
                        if self.cfg.voice.auto_send && self.input.is_empty() {
                            self.send(text).await;
                        } else {
                            if !self.input.is_empty() {
                                self.input.insert(" ");
                            }
                            self.input.insert(text.trim());
                        }
                    }
                    Err(e) => self.error(format!("voice: {e}")),
                }
            }
            Bg::K8s(result) => {
                match result {
                    Ok(c) => {
                        self.k8s_no_config = false;
                        if let Some(view) = self.k8s_view() {
                            view.set(c);
                        }
                    }
                    Err(crate::k8s::ReadError::NoConfig) => {
                        // There is no kubeconfig to infer, so there is no
                        // cluster to show: the strip drops rather than
                        // complain. The /kubenodes window, opened on purpose,
                        // still says why.
                        self.k8s_no_config = true;
                        if matches!(self.overlay, Overlay::K8s(_)) {
                            if let Some(view) = self.k8s_view() {
                                view.failed(crate::k8s::ReadError::NoConfig.to_string());
                            }
                        } else {
                            self.k8s_strip = None;
                        }
                    }
                    Err(e) => {
                        if let Some(view) = self.k8s_view() {
                            view.failed(e.to_string());
                        }
                    }
                }
            }
            Bg::K8sLogs(key, result) => {
                if let Overlay::K8s(view) = &mut self.overlay {
                    view.got_logs(key, result);
                }
            }
            Bg::Packs(run, said) => {
                // Only the job the window is on: one it has moved on from says nothing here.
                if let Overlay::Packs(view) = &mut self.overlay
                    && view.run == run
                {
                    view.got(said);
                    self.dirty = true;
                }
            }
            Bg::Pack(window, id, result) => {
                // Only for the window that asked: one closed since, with another open in
                // its place, would otherwise be shown the first one's answer.
                if let Overlay::Pack(view) = &mut self.overlay
                    && view.window == window
                {
                    view.got(id, result);
                    self.dirty = true;
                }
            }
        }
    }

    fn background(&self, label: &str, cmd: Command) {
        let tx = self.bg_tx.clone();
        let conn = self.conn.clone();
        let label = label.to_string();
        tokio::spawn(async move {
            let result = conn.call(cmd).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Bg::Done { label, result });
        });
    }

    /// The rows of the /trace window as it stands.
    fn trace_rows(&self) -> Vec<trace::Row> {
        match &self.trace {
            Some(v) => trace::rows(&v.spans, &v.notes, &v.folded, v.failed_only, crate::telemetry::now_ms()),
            None => Vec::new(),
        }
    }

    /// Read the steps again from what the daemon has recorded, keeping the cursor where it is.
    fn trace_load(&mut self) {
        let Some(root) = self.session.as_ref().map(|s| s.root_id.clone()) else { return };
        let spans = self.store.spans_for_root(&root).unwrap_or_default();
        let notes = crate::telemetry::Notes::load(&self.store, &spans);
        let Some(view) = &mut self.trace else { return };
        view.spans = spans;
        view.notes = notes;
        view.loaded = Instant::now();
        view.version += 1;
        let rows = self.trace_rows();
        let Some(view) = &mut self.trace else { return };
        if view.follow || !rows.iter().any(|r| r.id == view.sel) {
            let to = if view.follow { rows.last() } else { rows.first() };
            view.sel = to.map(|r| r.id).unwrap_or(0);
            view.scroll = 0;
        }
        self.dirty = true;
    }

    /// Keep an open trace current while anything in it is still in hand.
    fn refresh_trace(&mut self) {
        let Some(view) = &self.trace else { return };
        if !matches!(self.overlay, Overlay::Trace) {
            self.trace = None;
            return;
        }
        let in_hand = self.run_state == "running" || view.spans.iter().any(|s| s.dur_ms.is_none());
        if in_hand && view.loaded.elapsed() >= Duration::from_millis(1000) {
            self.trace_load();
        }
    }

    /// A key pressed in the /trace window. Gives the session and message to go to, when enter
    /// was pressed on a step.
    fn trace_key(&mut self, code: KeyCode) -> Option<(String, i64)> {
        let rows = self.trace_rows();
        let page = (self.view_h.saturating_sub(8) / 2).max(3) as usize;
        let view = self.trace.as_mut()?;
        let at = rows.iter().position(|r| r.id == view.sel).unwrap_or(0);
        let row = rows.get(at)?.clone();
        let mut to = at;
        match code {
            KeyCode::Up | KeyCode::Char('k') => to = at.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => to = (at + 1).min(rows.len() - 1),
            KeyCode::Home | KeyCode::Char('g') => to = 0,
            KeyCode::End | KeyCode::Char('G') => to = rows.len() - 1,
            KeyCode::PageUp => view.scroll = view.scroll.saturating_sub(page),
            KeyCode::PageDown | KeyCode::Char(' ') => view.scroll += page,
            KeyCode::Left | KeyCode::Char('h') if row.foldable && !row.folded => {
                view.folded.insert(row.id);
            }
            // From inside a run, left goes to its heading.
            KeyCode::Left | KeyCode::Char('h') => to = rows[..at].iter().rposition(|r| r.depth < row.depth).unwrap_or(at),
            KeyCode::Right | KeyCode::Char('l') if row.folded => {
                view.folded.remove(&row.id);
            }
            KeyCode::Enter if row.foldable && row.message == 0 => {
                if !view.folded.remove(&row.id) {
                    view.folded.insert(row.id);
                }
            }
            KeyCode::Enter if row.message > 0 => return Some((row.session.clone(), row.message)),
            KeyCode::Char('e') => {
                view.failed_only = !view.failed_only;
                view.version += 1;
            }
            KeyCode::Char('f') => {
                view.follow = !view.follow;
                if view.follow {
                    to = rows.len() - 1;
                }
            }
            _ => {}
        }
        if to != at {
            view.sel = rows[to].id;
            view.scroll = 0;
            // Moving up from the end is choosing a step: stop following.
            if to + 1 < rows.len() {
                view.follow = false;
            }
        }
        // After a filter, the cursor is put on something that is still there.
        let rows = self.trace_rows();
        let view = self.trace.as_mut()?;
        if !rows.iter().any(|r| r.id == view.sel) {
            view.sel = rows.first().map(|r| r.id).unwrap_or(0);
        }
        None
    }

    /// Keep an open /trace or /stats current, about once a second while the session works.
    fn refresh_live_view(&mut self) {
        let Some((cmd, at, follow)) = self.live_view else { return };
        if !matches!(self.overlay, Overlay::Text { .. }) {
            self.live_view = None;
            self.logs = None;
            return;
        }
        // The log moves whoever is working; a trace only while this session is.
        if (cmd != "/logs" && self.run_state != "running") || at.elapsed() < Duration::from_millis(1000) {
            return;
        }
        let Some(fresh) = self.live_lines(cmd) else { return };
        if let Overlay::Text { lines, scroll, .. } = &mut self.overlay {
            if *lines == fresh {
                self.live_view = Some((cmd, Instant::now(), follow));
                return;
            }
            if follow {
                *scroll = fresh.len();
            }
            *lines = fresh;
        }
        self.live_view = Some((cmd, Instant::now(), follow));
        self.dirty = true;
    }

    /// Put a theme in force and keep it: it is written to config.toml, so that it is
    /// the theme next time too.
    fn keep_theme(&mut self, name: &str) {
        theme::set(name);
        // Only this setting is changed, in the file as it stands now.
        let kept = Config::load(&self.paths).and_then(|mut cfg| {
            cfg.tui.theme = name.to_string();
            cfg.save(&self.paths)
        });
        self.cfg.tui.theme = name.to_string();
        match kept {
            Ok(()) => self.flash(format!("theme: {name}")),
            Err(e) => self.error(format!("the theme is {name} for now, but could not be saved: {e:#}")),
        }
        self.dirty = true;
    }

    fn draw_themes(&self, f: &mut Frame, area: Rect, sel: usize, before: &str) {
        let names = theme::names();
        let w = 74.min(area.width.saturating_sub(4)).max(30);
        let h = (names.len() as u16 + 2).min(area.height.saturating_sub(2)).max(5);
        let rect = Rect { x: area.x + (area.width.saturating_sub(w)) / 2, y: area.y + (area.height.saturating_sub(h)) / 2, width: w.min(area.width), height: h.min(area.height) };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(" theme ")
            .title_bottom(format!(" ↑↓ try · enter keep · esc back to {before} "));
        let room = block.inner(rect).height as usize;
        let offset = sel.saturating_sub(room.saturating_sub(1));
        let lines: Vec<Line> = names
            .iter()
            .enumerate()
            .skip(offset)
            .take(room)
            .map(|(i, name)| {
                let on = i == sel;
                let mut spans = vec![
                    Span::styled(if on { " ▸ " } else { "   " }, Style::new().fg(Color::LightBlue)),
                    Span::styled(format!("{name:<17}"), if on { Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD) } else { Style::new() }),
                ];
                match theme::find(name) {
                    Some(t) => {
                        // Its own colours, on its own ground, whatever theme is in force around it.
                        let ground = theme::shown(t.bg);
                        spans.push(Span::styled(" ", Style::new().bg(ground)));
                        for colour in [t.fg, t.accent, t.red, t.green, t.yellow, t.magenta, t.cyan, t.dim] {
                            spans.push(Span::styled("● ", Style::new().fg(theme::shown(colour)).bg(ground)));
                        }
                        spans.push(Span::raw("  "));
                        spans.push(Span::styled(t.about, Style::new().fg(Color::DarkGray)));
                    }
                    None => spans.push(Span::styled("your terminal's own colours", Style::new().fg(Color::DarkGray))),
                }
                Line::from(spans)
            })
            .collect();
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(lines).block(block), rect);
    }

    /// The goal and work panel's key: pop it in and go to it, then pop it out again.
    fn toggle_panel(&mut self) {
        if self.nav().iter().all(|n| n.anchor.is_none()) {
            if self.panel_hidden {
                // Nothing to go to, but the panel (and its visualiser) comes back.
                self.panel_hidden = false;
                self.say_if_crowded();
            } else {
                self.flash("nothing in the goal and work panel yet: it fills in with goals, work items and subagents");
            }
            self.dirty = true;
            return;
        }
        // Out, or in but not held: bring it in and take the keyboard to it.
        self.panel_hidden = false;
        self.files_focus = false;
        self.files_last = false;
        self.focus_panel();
        self.say_if_crowded();
        self.dirty = true;
    }

    /// The suggestion to show after the cursor, when it sits at the end of a command being typed.
    fn ghost(&self) -> Option<String> {
        if self.input.cursor != self.input.text.len() || self.completing.is_some() {
            return None;
        }
        // After `/cd `, the rest of the directory being typed.
        if let Some(typed) = complete::cd_typed(&self.input.text).filter(|t| !t.is_empty()) {
            return complete::cd_ghost(typed, std::path::Path::new(&self.here()));
        }
        complete::ghost(&self.input.text)
    }

    /// Read again what the explorer shows: the directory, what the file tools did
    /// there, and what changed on disk. Often while the session works, now and
    /// then while it rests; at once when `now` is set.
    fn refresh_files(&mut self, now: bool) {
        if !self.files_visible {
            return;
        }
        // A move to another directory (/cd, another session) shows at once, and starts the folds afresh.
        let here = self.here();
        let moved = here != self.files_root;
        if moved {
            self.files_root = here;
            self.files_folds = Default::default();
            self.files_sel = 0;
        }
        let now = now || moved;
        let working = self.run_state == "running";
        let every = Duration::from_millis(if working { 700 } else { 4000 });
        if !now && self.files_read.is_some_and(|at| at.elapsed() < every) {
            return;
        }
        let root = std::path::PathBuf::from(self.here());
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let (touched, since) = match &self.session {
            Some(session) => {
                let calls: Vec<files::Call> = self
                    .store
                    .file_calls(&session.root_id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(name, input, status, is_error, result, message_id, session, cwd, resolved)| files::Call { name, input, status, is_error, result, message_id, session, cwd, resolved })
                    .collect();
                (files::touches(&calls, &session.id), Some(std::time::UNIX_EPOCH + Duration::from_secs(session.created_at.max(0) as u64)))
            }
            None => (Default::default(), None),
        };
        // Looking over the disk for what commands changed costs more, so it is done less often.
        let scan_every = Duration::from_secs(if working { 3 } else { 10 });
        if now || self.files_scanned.is_none_or(|at| at.elapsed() >= scan_every) {
            self.files_on_disk = since.map(|since| files::changed_on_disk(&root, since)).unwrap_or_default();
            self.files_scanned = Some(Instant::now());
        }
        let rows = files::rows(&root, &touched, &self.files_on_disk, &self.files_folds);
        if rows != self.files_rows {
            self.files_rows = rows;
            self.dirty = true;
        }
        self.files_sel = self.files_sel.min(self.files_rows.len().saturating_sub(1));
        self.files_read = Some(Instant::now());
    }

    /// Keep the explorer's lower half: the notes of the connected vault, asked for
    /// off the UI thread so a vault on a slow drive does not stall the screen.
    fn refresh_vault_notes(&mut self) {
        if !self.files_visible {
            return;
        }
        let raw = self.cfg.obsidian.vault.trim();
        if raw.is_empty() {
            self.vault_notes.clear();
            self.vault_sel = 0;
            self.vault_search.clear();
            self.vault_notes_root = std::path::PathBuf::new();
            self.vault_notes_asked = None;
            return;
        }
        let root = crate::util::expand_tilde(raw);
        if self.vault_notes_root != root {
            // A different vault: start afresh.
            self.vault_notes.clear();
            self.vault_sel = 0;
            self.vault_search.clear();
            self.vault_notes_root = root.clone();
            self.vault_notes_asked = None;
            self.dirty = true;
        }
        // A list that fresh is left alone; one asked for recently is not asked again.
        if self.vault_notes_asked.is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
            return;
        }
        if !self.vault.is_some_and(|(there, _)| there) {
            return; // out of reach: nothing to list; asked again once it is back
        }
        self.vault_notes_asked = Some(Instant::now());
        let folder = self.cfg.obsidian.folder.clone();
        let exclude = self.cfg.obsidian.exclude.clone();
        let tx = self.bg_tx.clone();
        tokio::task::spawn_blocking(move || {
            let vault = crate::obsidian::Vault::at(root, &folder, &exclude);
            let _ = tx.send(Bg::VaultNotes { root: vault.root.clone(), notes: vault.notes() });
        });
    }

    /// The explorer's key: show it and go to it, then hide it.
    fn toggle_files(&mut self) {
        match (self.files_visible, self.files_focus) {
            (false, _) => {
                self.files_visible = true;
                self.files_focus = true;
                self.files_last = true;
                self.panel_focus = false;
                self.refresh_files(true);
                self.refresh_vault_notes();
                // Start where the work is: the file being worked on, else the last one touched here.
                let on = |m: files::Mark| self.files_rows.iter().position(|r| !r.dir && !r.elsewhere && r.mark == m);
                self.files_sel = on(files::Mark::Now)
                    .or_else(|| self.files_rows.iter().enumerate().filter(|(_, r)| !r.elsewhere && r.anchor.is_some()).max_by_key(|(_, r)| r.anchor).map(|(i, _)| i))
                    .unwrap_or(0);
            }
            (true, false) => {
                self.files_focus = true;
                self.files_last = true;
                self.panel_focus = false;
            }
            (true, true) => {
                self.files_visible = false;
                self.files_focus = false;
            }
        }
        self.say_if_crowded();
        self.dirty = true;
    }

    /// Keys while the explorer has the keyboard. Returns false for keys it does not use.
    fn files_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        let in_vault = self.files_side == FilesSide::Vault && !self.vault_notes.is_empty();
        // Shift+up/down moves between the two halves, once both are there.
        if key.modifiers.contains(KeyModifiers::SHIFT) && !self.vault_notes.is_empty() {
            match key.code {
                KeyCode::Up => {
                    self.files_side = FilesSide::Tree;
                    self.dirty = true;
                    return true;
                }
                KeyCode::Down => {
                    self.files_side = FilesSide::Vault;
                    self.dirty = true;
                    return true;
                }
                _ => {}
            }
        }
        if in_vault {
            return self.vault_notes_key(key);
        }
        if self.files_rows.is_empty() {
            return false;
        }
        let last = self.files_rows.len() - 1;
        let row = self.files_rows[self.files_sel.min(last)].clone();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.files_sel = self.files_sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.files_sel = (self.files_sel + 1).min(last),
            KeyCode::Home | KeyCode::Char('g') => self.files_sel = 0,
            KeyCode::End | KeyCode::Char('G') => self.files_sel = last,
            KeyCode::PageUp => self.files_sel = self.files_sel.saturating_sub(10),
            KeyCode::PageDown => self.files_sel = (self.files_sel + 10).min(last),
            // A folder opens and shuts; a file narsil touched in this conversation is gone to.
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') if row.dir => {
                if row.open {
                    self.files_folds.opened.remove(&row.path);
                    self.files_folds.shut.insert(row.path.clone());
                } else {
                    self.files_folds.shut.remove(&row.path);
                    self.files_folds.opened.insert(row.path.clone());
                }
                self.refresh_files(true);
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open_file(&row),
            // Left shuts the folder, or goes up to the one this is in.
            KeyCode::Left | KeyCode::Char('h') if row.dir && row.open => {
                self.files_folds.opened.remove(&row.path);
                self.files_folds.shut.insert(row.path.clone());
                self.refresh_files(true);
            }
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(up) = row.path.parent().and_then(|dir| self.files_rows.iter().position(|r| r.dir && r.path == dir)) {
                    self.files_sel = up;
                }
            }
            KeyCode::Esc => self.files_focus = false,
            _ => return false,
        }
        self.dirty = true;
        true
    }

    /// Keys while the lower half, the vault's notes, has the keyboard.
    fn vault_notes_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        // While a search is being typed, letters extend it and backspace trims it;
        // the movement keys still move through the matches.
        if !self.vault_search.is_empty() {
            match key.code {
                KeyCode::Char(c) if !ctrl && !alt => {
                    self.vault_search.push(c);
                    self.vault_keep_sel();
                    self.dirty = true;
                    return true;
                }
                KeyCode::Backspace => {
                    self.vault_search.pop();
                    self.vault_keep_sel();
                    self.dirty = true;
                    return true;
                }
                KeyCode::Esc => {
                    self.vault_search.clear();
                    self.dirty = true;
                    return true;
                }
                _ => {}
            }
        }
        match key.code {
            // `/` begins a search across the vault's notes.
            KeyCode::Char('/') if !ctrl && !alt => {
                self.vault_search.push('/');
                self.dirty = true;
                return true;
            }
            KeyCode::Up | KeyCode::Char('k') => self.vault_move(-1),
            KeyCode::Down | KeyCode::Char('j') => self.vault_move(1),
            KeyCode::Home | KeyCode::Char('g') => self.vault_sel = self.vault_matches().first().copied().unwrap_or(0),
            KeyCode::End | KeyCode::Char('G') => self.vault_sel = self.vault_matches().last().copied().unwrap_or(0),
            KeyCode::PageUp => self.vault_move(-10),
            KeyCode::PageDown => self.vault_move(10),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.open_vault_note(),
            KeyCode::Left | KeyCode::Char('h') => self.files_side = FilesSide::Tree,
            KeyCode::Esc => self.files_focus = false,
            _ => return false,
        }
        self.dirty = true;
        true
    }

    /// The indices of `vault_notes` whose path contains the search, all of them when there is none.
    fn vault_matches(&self) -> Vec<usize> {
        vault_notes_matching(&self.vault_notes, &self.vault_search)
    }

    /// Move the selection `delta` places among the notes that match the search.
    fn vault_move(&mut self, delta: isize) {
        let matches = self.vault_matches();
        if matches.is_empty() {
            self.vault_sel = 0;
            return;
        }
        let pos = matches.iter().position(|&i| i == self.vault_sel).unwrap_or(0) as isize;
        self.vault_sel = matches[(pos + delta).clamp(0, matches.len() as isize - 1) as usize];
    }

    /// After the search or the selection changes, keep the selection on a note that matches.
    fn vault_keep_sel(&mut self) {
        let matches = self.vault_matches();
        self.vault_sel = if matches.is_empty() {
            0
        } else if matches.contains(&self.vault_sel) {
            self.vault_sel
        } else {
            matches[0]
        };
    }

    /// Open the note under the cursor in the vault's lower half, in a read-only window.
    fn open_vault_note(&mut self) {
        if !self.vault_matches().contains(&self.vault_sel) {
            return; // a search with no matches: nothing to open
        }
        let Some(rel) = self.vault_notes.get(self.vault_sel).cloned() else { return };
        let path = crate::util::expand_tilde(self.cfg.obsidian.vault.trim()).join(&rel);
        let Ok(text) = std::fs::read_to_string(&path) else {
            self.flash(format!("could not read {} (is the vault there?)", rel.display()));
            return;
        };
        self.logs = None;
        self.file_view = None;
        self.overlay = Overlay::Text { title: files::short(&path), lines: crate::secrets::kept(&text).lines().map(str::to_string).collect(), scroll: 0 };
        self.dirty = true;
    }

    /// Open a window on one file: what narsil has done to it in this session,
    /// latest first, and what stands changed in it against git.
    fn open_file(&mut self, row: &files::Row) {
        let root = self.session.as_ref().map(|s| s.root_id.clone()).unwrap_or_default();
        let ops: Vec<files::Op> = self
            .store
            .file_history(&root)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, input, _, _, _, _, _, _, _, cwd, resolved)| {
                let at = match resolved {
                    Some(path) => std::path::PathBuf::from(path),
                    None => crate::obsidian::lexical(&crate::tools::resolve(cwd, input.get("path").and_then(|p| p.as_str()).unwrap_or(""))),
                };
                at == row.path
            })
            .map(|(name, input, status, is_error, result, at, _, _, agent, _, _)| files::Op { name, input, status, is_error, result, at, agent })
            .collect();
        let mut lines = files::history(&ops);
        if lines.is_empty() {
            lines.push(match row.mark {
                files::Mark::Disk => "Changed on disk during this session, by a command rather than a file tool.".to_string(),
                _ => "narsil has not read or written this file in this session.".to_string(),
            });
        }
        // What is on screen can be seen over a shoulder: credentials are masked here too.
        let mut lines: Vec<String> = lines.iter().map(|l| crate::secrets::kept(l)).collect();
        // The whole file, with what stands changed against git marked + and -,
        // so a change a shell command made shows up too.
        let diff = files::against_git(&row.path);
        if diff != files::GitDiff::default() {
            lines.push(String::new());
            lines.extend(diff.header.map(str::to_string));
            lines.extend(diff.note);
        }
        self.logs = None;
        self.file_view = Some(FileView { anchor: row.anchor, starts: lines.len() });
        lines.extend(diff.lines);
        self.overlay = Overlay::Text { title: files::short(&row.path), lines, scroll: 0 };
        self.dirty = true;
    }

    /// The widths of the explorer and of the objectives panel in a window this wide.
    fn sides(&self, total: u16) -> (u16, u16) {
        // Always there unless put away: the activity visualiser lives at its foot.
        side_widths(total, self.files_visible, !self.panel_hidden, self.files_last)
    }

    /// After one of the two panels is asked for: say so if the window is too narrow for both,
    /// since the other has just given way to it.
    fn say_if_crowded(&mut self) {
        if self.files_visible && !self.panel_hidden {
            let (files, objectives) = self.sides(self.last_width);
            if files == 0 || objectives == 0 {
                self.flash("too narrow for both panels: 80 columns shows them side by side");
            }
        }
    }

    fn draw_files(&mut self, f: &mut Frame, area: Rect) {
        if self.vault_notes.is_empty() {
            self.draw_file_tree(f, area, self.files_focus);
            return;
        }
        let [tree, vault] = Layout::vertical([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(area);
        self.draw_file_tree(f, tree, self.files_focus && self.files_side == FilesSide::Tree);
        self.draw_vault_notes(f, vault, self.files_focus && self.files_side == FilesSide::Vault);
    }

    /// The upper half of the explorer: the directory tree, as it was before the pane split.
    fn draw_file_tree(&self, f: &mut Frame, area: Rect, focus: bool) {
        let hint = match (focus, area.width) {
            (true, w) if w >= 34 => " ↑↓ · enter open, go to · shift+↓ vault · esc ",
            (true, _) => " ↑↓ enter shift+↓ esc ",
            (false, w) if w >= 36 => " + new  ~ changed  ○ read  ▶ now ",
            (false, w) if w >= 24 => " +new ~chg ○read ▶now ",
            (false, _) => "",
        };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(if focus { Color::LightBlue } else { Color::DarkGray }))
            .title(match self.on_host() {
                Some(host) => format!(" files {} {} ", render::REMOTE_MARK, first_line(&host, 16)),
                None => " files ".to_string(),
            })
            .title_bottom(hint);
        let inner = block.inner(area);
        let width = inner.width.saturating_sub(1) as usize;
        let dim = Style::new().fg(Color::DarkGray);
        let clip = |text: &str, room: usize| -> String {
            if text.chars().count() > room { format!("{}…", text.chars().take(room.saturating_sub(1)).collect::<String>()) } else { text.to_string() }
        };
        // A path that is too long keeps its end: that is the part that says which file it is.
        let tail = |text: &str, room: usize| -> String {
            let n = text.chars().count();
            if n > room { format!("…{}", text.chars().skip(n - room.saturating_sub(1)).collect::<String>()) } else { text.to_string() }
        };
        let colour = |mark: files::Mark| match mark {
            files::Mark::Now => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
            files::Mark::Created => Style::new().fg(Color::Green),
            files::Mark::Changed => Style::new().fg(Color::Yellow),
            files::Mark::Disk => Style::new().fg(Color::Yellow).add_modifier(Modifier::DIM),
            files::Mark::Read => Style::new().fg(Color::Cyan),
            files::Mark::None => Style::new(),
        };
        // The directory itself, then the tree, then what was touched elsewhere.
        let mut lines: Vec<Line<'static>> = vec![Line::styled(format!(" {}", tail(&files::short(std::path::Path::new(&self.here())), width)), dim.add_modifier(Modifier::BOLD))];
        let mut selected_line = 0usize;
        let mut now_line: Option<usize> = None;
        let mut headed = false;
        for (i, row) in self.files_rows.iter().enumerate() {
            if row.elsewhere && !std::mem::replace(&mut headed, true) {
                lines.push(Line::default());
                lines.push(Line::styled(" ELSEWHERE", dim.add_modifier(Modifier::BOLD)));
            }
            let pad = "  ".repeat(row.depth);
            let room = width.saturating_sub(pad.chars().count() + 3).max(6);
            let (glyph, glyph_style, name_style) = if row.elsewhere {
                (row.mark.glyph(), dim, dim)
            } else if row.dir {
                (if row.open { "▾" } else { "▸" }, dim, Style::new().fg(Color::LightBlue))
            } else {
                (row.mark.glyph(), colour(row.mark), if row.mark == files::Mark::None { Style::new() } else { colour(row.mark) })
            };
            let name = if row.elsewhere { tail(&row.name, room) } else { clip(&row.name, room) };
            let mut spans = vec![Span::raw(format!(" {pad}")), Span::styled(format!("{glyph} "), glyph_style), Span::styled(name, name_style)];
            // A shut folder still says that something happened inside it.
            if row.dir && !row.open && row.mark != files::Mark::None {
                spans.push(Span::styled(format!(" {}", row.mark.glyph()), colour(row.mark)));
            }
            let mut line = Line::from(spans);
            if focus && i == self.files_sel {
                selected_line = lines.len();
                line = line.style(Style::new().bg(Color::LightBlue).fg(Color::Black));
            }
            if row.mark == files::Mark::Now && !row.dir && now_line.is_none() {
                now_line = Some(lines.len());
            }
            lines.push(line);
        }
        if self.files_rows.is_empty() {
            lines.push(Line::styled(" (empty)", dim));
        }
        // Keep in view the row the keyboard is on, or else the file being worked on.
        let room = inner.height as usize;
        let keep = if focus { selected_line } else { now_line.unwrap_or(0) };
        let offset = keep.saturating_sub(room.saturating_sub(2)).min(lines.len().saturating_sub(room));
        f.render_widget(Paragraph::new(lines.into_iter().skip(offset).take(room).collect::<Vec<_>>()).block(block), area);
    }

    /// The lower half of the explorer: the connected vault's notes, one per line.
    fn draw_vault_notes(&self, f: &mut Frame, area: Rect, focus: bool) {
        let matches = self.vault_matches();
        let searching = !self.vault_search.is_empty();
        let n = matches.len();
        let hint: String = match (focus, searching, area.width) {
            (true, true, _) => " type to filter · enter open · esc clear ".to_string(),
            (true, false, w) if w >= 46 => " / search · ↑↓ · enter open note · shift+↑ files · esc ".to_string(),
            (true, false, w) if w >= 34 => " / search · ↑↓ enter open note · esc ".to_string(),
            (true, false, _) => " / ↑↓ enter esc ".to_string(),
            (false, _, _) => format!(" {n} notes "),
        };
        let title = if searching {
            format!(" vault {}▏ ", self.vault_search)
        } else {
            " vault ".to_string()
        };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(if focus { Color::LightBlue } else { Color::DarkGray }))
            .title(title)
            .title_bottom(hint);
        let inner = block.inner(area);
        let width = inner.width.saturating_sub(1) as usize;
        let dim = Style::new().fg(Color::DarkGray);
        let tail = |text: &str, room: usize| -> String {
            let n = text.chars().count();
            if n > room { format!("…{}", text.chars().skip(n - room.saturating_sub(1)).collect::<String>()) } else { text.to_string() }
        };
        let mut lines: Vec<Line<'static>> = Vec::with_capacity(n);
        for &idx in &matches {
            let rel = &self.vault_notes[idx];
            let mut line = Line::styled(format!(" {}", tail(&rel.to_string_lossy(), width)), Style::new());
            if focus && idx == self.vault_sel {
                line = line.style(Style::new().bg(Color::LightBlue).fg(Color::Black));
            }
            lines.push(line);
        }
        if searching && matches.is_empty() {
            lines.push(Line::styled(" no notes match ", dim));
        }
        let room = inner.height as usize;
        // With a filter, the selection is a note, not a line, so the view starts at its match.
        let keep = if focus {
            if searching { matches.iter().position(|&i| i == self.vault_sel).unwrap_or(0) } else { self.vault_sel }
        } else {
            0
        };
        let offset = keep.saturating_sub(room.saturating_sub(1)).min(lines.len().saturating_sub(room));
        f.render_widget(Paragraph::new(lines.into_iter().skip(offset).take(room).collect::<Vec<_>>()).block(block), area);
    }

    /// Where this tab is working: the session's directory, or the one the next session will start in.
    fn here(&self) -> String {
        self.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| self.cwd.clone())
    }

    /// Complete the command being typed. The first tab takes the best match;
    /// more tabs walk through the others (shift+tab walks back). Returns false
    /// when there is no command being typed, so tab can mean something else.
    fn complete_command(&mut self, backward: bool) -> bool {
        let at_end = self.input.cursor == self.input.text.len();
        let typed = match &self.completing {
            Some((typed, _)) => typed.clone(),
            None if at_end && (complete::typing_command(&self.input.text) || complete::cd_typed(&self.input.text).is_some()) => self.input.text.clone(),
            None => return false,
        };
        // A directory after `/cd `: the same keys, over the folders that fit.
        if let Some(part) = complete::cd_typed(&typed) {
            let found = complete::directories(part, std::path::Path::new(&self.here()));
            if found.is_empty() {
                self.completing = None;
                self.flash(if part.is_empty() { "no folders here".to_string() } else { format!("no folder starts with {part}") });
                return true;
            }
            let at = match &self.completing {
                None => 0,
                Some((_, at)) if backward => (*at + found.len() - 1) % found.len(),
                Some((_, at)) => (*at + 1) % found.len(),
            };
            self.input.set(format!("/cd {}", found[at]));
            // With one that fits there is nothing to walk through: the next tab goes on inside it.
            self.completing = (found.len() > 1).then_some((typed, at));
            self.dirty = true;
            return true;
        }
        let found = complete::matches(&typed);
        if found.is_empty() {
            self.flash(format!("no command starts with {typed}; /help lists them"));
            return true;
        }
        let at = match &self.completing {
            None => 0,
            Some((_, at)) if backward => (*at + found.len() - 1) % found.len(),
            Some((_, at)) => (*at + 1) % found.len(),
        };
        self.input.set(complete::completed(found[at], found.len() == 1));
        // With one match there is nothing to walk through: the next tab is free again.
        self.completing = (found.len() > 1).then_some((typed, at));
        self.dirty = true;
        true
    }

    /// Add up again what this session and its subagents have used.
    fn refresh_meter(&mut self) {
        if let Some(root) = self.session.as_ref().map(|s| s.root_id.clone()) {
            self.meter = crate::usage::totals(&self.store, &root);
            self.dirty = true;
        }
    }

    /// The lines of the /trace or /stats view, read from what the daemon has recorded so far.
    fn live_lines(&self, cmd: &str) -> Option<Vec<String>> {
        if cmd == "/logs" {
            return Some(self.log_lines());
        }
        if cmd == "/usage" {
            // Read again from the database: the copy here is as old as the last event.
            let session = self.store.get_session(&self.session.as_ref()?.root_id).ok().flatten()?;
            return Some(match crate::usage::report(&self.store, &self.cfg, &session) {
                Ok(report) => crate::usage::window(&report, self.overlay_text_width()),
                Err(e) => vec![format!("could not read what was used: {e}")],
            });
        }
        let root = self.session.as_ref().map(|s| s.root_id.clone())?;
        let spans = self.store.spans_for_root(&root).unwrap_or_default();
        let now = crate::telemetry::now_ms();
        let mut lines = Vec::new();
        if spans.is_empty() {
            lines.push("Nothing is recorded for this session yet. Steps are recorded from the first message on.".into());
        } else if cmd == "/trace" {
            let notes = crate::telemetry::Notes::load(&self.store, &spans);
            lines.extend(crate::telemetry::tree(&spans, &notes, now, self.overlay_text_width()));
            lines.push(String::new());
            lines.extend(crate::telemetry::summary(&spans, now));
        } else {
            lines.extend(crate::telemetry::stats_window(&spans, now));
            lines.push(String::new());
            lines.push("# the interface".to_string());
            lines.push(format!("  last frame drawn in {} ms, slowest {} ms", self.frame_ms.0, self.frame_ms.1));
            lines.push(format!("  {} transcript entries", self.entries.len()));
        }
        Some(lines)
    }

    /// The daemon's log as the /logs window is set to show it.
    fn log_lines(&self) -> Vec<String> {
        let Some(view) = &self.logs else { return Vec::new() };
        let file = self.paths.log_file();
        // The last stretch of the file is plenty to look through, and quick to read every second.
        let text = std::fs::read(&file)
            .map(|bytes| String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(2 * 1024 * 1024)..]).into_owned())
            .unwrap_or_default();
        let root = self.session.as_ref().map(|s| s.root_id.as_str()).filter(|_| view.mine);
        let mut lines = crate::telemetry::log_view(&text, view.min, root, &view.find);
        if view.wrap {
            // The whole of each line, run on under itself, set in so that the times still line up down the edge.
            let room = (self.last_width.saturating_sub(6).clamp(20, 400) as usize).saturating_sub(4).max(30);
            lines = lines
                .iter()
                .flat_map(|line| {
                    let mut pieces = wrap(line, room.saturating_sub(4)).into_iter();
                    let first = pieces.next().unwrap_or_default();
                    std::iter::once(first).chain(pieces.map(|rest| format!("    {rest}"))).collect::<Vec<_>>()
                })
                .collect();
        }
        if lines.is_empty() {
            lines.push(if text.is_empty() {
                format!("There is no log yet at {}.", file.display())
            } else {
                "Nothing in the log matches. e w i a change the level, s the session, / what to find.".to_string()
            });
        }
        lines
    }

    /// Show the log again after a filter changed, at its end.
    fn relog(&mut self) {
        let lines = self.log_lines();
        let title = self.logs.as_ref().map(|v| v.title(self.session.as_ref().map(|s| s.id.as_str()))).unwrap_or_default();
        self.live_view = Some(("/logs", Instant::now(), true));
        self.overlay = Overlay::Text { title, scroll: lines.len(), lines };
        self.dirty = true;
    }

    /// A key pressed in the /logs window. Returns whether it was one of its own.
    fn log_key(&mut self, code: KeyCode) -> bool {
        let Some(view) = &mut self.logs else { return false };
        if view.typing {
            match code {
                KeyCode::Enter => view.typing = false,
                KeyCode::Esc => {
                    view.typing = false;
                    view.find.clear();
                }
                KeyCode::Backspace => {
                    view.find.pop();
                }
                KeyCode::Char(c) => view.find.push(c),
                _ => return true,
            }
            self.relog();
            return true;
        }
        match code {
            KeyCode::Char('e') => view.min = 3,
            KeyCode::Char('w') => view.min = 2,
            KeyCode::Char('i') => view.min = 1,
            KeyCode::Char('a') => view.min = 0,
            KeyCode::Char('s') => view.mine = !view.mine,
            KeyCode::Char('/') => view.typing = true,
            KeyCode::Char('c') => view.find.clear(),
            KeyCode::Char('l') => view.wrap = !view.wrap,
            KeyCode::Char('f') => {
                // Back to the end, and keep up with it.
                self.relog();
                return true;
            }
            _ => return false,
        }
        self.relog();
        true
    }

    /// Characters of text that fit across the text overlay.
    fn overlay_text_width(&self) -> usize {
        (self.last_width.saturating_sub(6).clamp(20, 100) as usize).saturating_sub(4)
    }

    /// Whether the text overlay on screen is the log.
    fn showing_logs(&self) -> bool {
        self.logs.is_some() && matches!(self.overlay, Overlay::Text { .. })
    }

    // ---- choosing a model -------------------------------------------------

    /// The model a message sent now would go to.
    fn model_in_use(&self) -> String {
        match (&self.session, &self.pending_model) {
            (Some(s), _) => s.model.clone(),
            (None, Some(m)) => m.clone(),
            (None, None) => self.cfg.model.default.clone(),
        }
    }

    /// Ask the daemon what every provider offers, then open a picker.
    fn fetch_models(&mut self, view: PickerView) {
        self.flash("asking the providers for their models…");
        let tx = self.bg_tx.clone();
        let conn = self.conn.clone();
        tokio::spawn(async move {
            let result = conn.call(Command::Models).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Bg::Models { result, view });
        });
    }

    fn show_picker(&mut self, v: Value, view: PickerView) {
        let all: Vec<ProviderModels> = serde_json::from_value(v["providers"].clone()).unwrap_or_default();
        let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let mut picker = Picker::new(all, self.model_in_use(), text("default"), text("subagent"));
        match view {
            PickerView::Providers => {
                let in_use = picker.session.split('/').next().unwrap_or_default().to_string();
                let sel = picker.all.iter().position(|p| p.name == in_use).unwrap_or(0);
                self.overlay = Overlay::Providers { data: picker, sel };
            }
            PickerView::Models { only, filter } => {
                if let Some(name) = &only {
                    if !picker.all.iter().any(|p| p.name == *name) {
                        self.flash(format!("there is no provider named {name}; /provider lists them"));
                        return;
                    }
                }
                picker.only = only;
                picker.filter = filter;
                picker.seek_current();
                self.overlay = Overlay::Models(picker);
            }
        }
    }

    /// Use `model` for the session on screen, for new sessions, or for subagents.
    async fn apply_model(&mut self, target: Target, model: String) {
        match target {
            Target::Session => match self.sid() {
                Some(sid) => match self.conn.call(Command::SetModel { session: sid, model: model.clone() }).await {
                    // The transcript records the change; the status line shows the new model.
                    Ok(said) => {
                        if said["deferred"] == true {
                            self.flash(format!("{model} takes over at the next step"));
                        }
                        self.refresh_session().await
                    }
                    Err(e) => self.error(format!("{e:#}")),
                },
                None => {
                    self.flash(format!("the next session will use {model}"));
                    self.pending_model = Some(model);
                }
            },
            Target::Default | Target::Subagent => {
                let role = if target == Target::Default { "default" } else { "subagent" };
                match self.conn.call(Command::SetConfigModel { role: role.into(), model: model.clone() }).await {
                    Ok(_) => {
                        if let Ok(cfg) = Config::load(&self.paths) {
                            self.cfg = cfg;
                        }
                        self.flash(match (target, model.is_empty()) {
                            (Target::Default, _) => format!("new sessions will use {model} (saved to config.toml)"),
                            (_, true) => "subagents will use the same model as their session (saved to config.toml)".into(),
                            (_, false) => format!("subagents will use {model} (saved to config.toml)"),
                        });
                    }
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
        }
    }

    // ---- actions ----------------------------------------------------------

    async fn send(&mut self, text: String) {
        if self.session.is_none() {
            let created = self
                .conn
                .call(Command::SessionCreate { cwd: self.cwd.clone(), title: None, model: self.pending_model.clone() })
                .await
                .and_then(|v| Ok(serde_json::from_value::<Session>(v["session"].clone())?));
            match created {
                Ok(s) => {
                    self.pending_model = None;
                    if let Some(mode) = self.pending_mode.take() {
                        let _ = self.conn.call(Command::SetMode { session: s.id.clone(), mode }).await;
                    }
                    if let Err(e) = self.attach(&s.id).await {
                        self.error(format!("{e:#}"));
                        return;
                    }
                }
                Err(e) => {
                    self.error(format!("{e:#}"));
                    self.input.set(text);
                    return;
                }
            }
        }
        let Some(sid) = self.sid() else { return };
        let queued = self.run_state == "running";
        // The images still marked in the text go with it.
        let images = crate::attach::marked(&text);
        match self.conn.call(Command::Send { session: sid, text: text.clone(), images, pictures: Vec::new() }).await {
            Ok(_) => {
                self.scroll = 0;
                if queued {
                    self.note(format!("queued for the next step: {}", first_line(&text, 100)));
                }
                if self.session.as_ref().is_some_and(|s| s.title.is_empty()) {
                    self.refresh_session().await; // the first message names the session
                }
            }
            Err(e) => {
                self.error(format!("{e:#}"));
                self.input.set(text);
            }
        }
    }

    async fn submit(&mut self) {
        let text = self.input.take();
        if text.trim().is_empty() {
            return;
        }
        let _ = self.store.history_add(&text, &self.cwd);
        if text.starts_with('/') {
            self.command(text.trim()).await;
        } else if self.is_shell(&text) {
            self.shell(text[1..].trim());
        } else {
            // A new thing asked for clears away what was finished before it: plans that are
            // done leave the panel (they stay on record), and this becomes the objective.
            if self.run_state != "running" {
                let finished: Vec<String> = self.work.items.iter().filter(|i| i.parent.is_none() && i.closed()).map(|i| i.id.clone()).collect();
                self.work_cleared.extend(finished);
            }
            self.send(text).await;
        }
    }

    /// Whether what is typed is a shell command of the user's own: it starts with `!`.
    /// A scripted model is told what to do in the same way (`!bash`, `!say`), and keeps those.
    fn is_shell(&self, text: &str) -> bool {
        let Some(rest) = text.strip_prefix('!') else { return false };
        let model = self.session.as_ref().map(|s| s.model.as_str()).unwrap_or(&self.cfg.model.default);
        let scripted = self.cfg.providers.get(model.split('/').next().unwrap_or("")).is_some_and(|p| p.kind == "mock");
        let word = rest.split_whitespace().next().unwrap_or("");
        !(scripted && matches!(word, "bash" | "tool" | "tools" | "say" | "after"))
    }

    /// Whether a `!` command is being typed, and the input is the user's to type in.
    fn shell_typed(&self) -> bool {
        self.approvals.is_empty() && self.is_shell(&self.input.text)
    }

    /// Run a command of the user's own where the session is: on this machine, or on its host.
    /// It goes through the daemon, which reaches the host, and comes back as `Bg::Shell`.
    fn shell(&mut self, command: &str) {
        if command.is_empty() {
            self.flash("! runs a shell command: ! ls");
            return;
        }
        self.shell_count += 1;
        let id = format!("{}-{}", std::process::id(), self.shell_count);
        let place = self.here();
        let host = crate::remote::split(&place).map(|(host, _)| host.to_string());
        self.push(Item::Shell { id: id.clone(), command: command.to_string(), host, output: None, is_error: false, seen: true });
        self.shells.push(id.clone());
        self.scroll = 0;
        let cmd = Command::Shell {
            session: self.sid(),
            place,
            command: command.to_string(),
            id: id.clone(),
            auth_sock: std::env::var("SSH_AUTH_SOCK").unwrap_or_default(),
        };
        let (tx, conn) = (self.bg_tx.clone(), self.conn.clone());
        tokio::spawn(async move {
            let result = conn.call(cmd).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Bg::Shell { id, result });
        });
    }

    fn shell_entry(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().rev().find(|e| matches!(&e.item, Item::Shell { id: i, .. } if i == id))
    }

    fn on_shell(&mut self, id: &str, result: Result<Value, String>) {
        self.shells.retain(|s| s != id);
        let (said, failed, noted) = match result {
            Ok(v) => (v["output"].as_str().unwrap_or("").to_string(), v["is_error"] == true, v["noted"] == true),
            Err(e) => (e, true, false),
        };
        let in_session = self.session.is_some();
        if let Some(e) = self.shell_entry(id) {
            if let Item::Shell { output, is_error, seen, .. } = &mut e.item {
                *output = Some(said);
                *is_error = failed;
                // With no session there is no agent yet to show it to, and nothing to say about that.
                *seen = noted || !in_session;
            }
            e.touch();
        }
        self.dirty = true;
    }

    /// Stop the `!` commands still running. Whether there were any.
    fn stop_shells(&mut self) -> bool {
        for id in self.shells.clone() {
            let conn = self.conn.clone();
            tokio::spawn(async move {
                let _ = conn.call(Command::ShellStop { id }).await;
            });
        }
        !self.shells.is_empty()
    }

    async fn interrupt(&mut self) {
        let Some(sid) = self.sid() else { return };
        match self.conn.call(Command::Interrupt { session: sid }).await {
            Ok(v) if v["paused_goal"] == true => self.note("goal paused; /continue resumes it"),
            Ok(v) if v["stopped"] == true => self.note("interrupted"),
            Ok(_) => {}
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn open_sessions(&mut self) {
        match self.store.list_sessions(false, 100) {
            Ok(list) if list.is_empty() => self.flash("no sessions yet"),
            Ok(list) => self.overlay = Overlay::Sessions { list, sel: 0 },
            Err(e) => self.error(format!("{e:#}")),
        }
        self.dirty = true;
    }

    fn open_goals(&mut self) {
        match self.store.goal_list(true) {
            Ok(list) if list.is_empty() => {
                // Nothing to list: the command waits in the input to be told what to achieve.
                self.flash("no goals yet: say what to achieve");
                if self.input.is_empty() {
                    self.input.set("/goal ".to_string());
                }
            }
            Ok(list) => self.overlay = Overlay::Goals { list, sel: 0 },
            Err(e) => self.error(format!("{e:#}")),
        }
        self.dirty = true;
    }

    /// Read the image clipboard and chip it. An error is said; the chip is the confirmation.
    async fn paste_image(&mut self) {
        let dir = self.paths.runtime_dir.join("clips");
        match clipimage::read_image(&dir).await {
            Ok(path) => {
                self.input.insert_image(&path);
                if let Some((x, y)) = self.mouse_at {
                    self.note_pointer(x, y);
                }
            }
            Err(e) => self.flash(format!("{e:#}")),
        }
    }

    fn toggle_voice(&mut self) {
        if self.transcribing {
            return;
        }
        if let Some(rec) = self.recorder.take() {
            self.transcribing = true;
            let cfg = self.cfg.voice.clone();
            let tx = self.bg_tx.clone();
            tokio::spawn(async move {
                let result = rec.finish(&cfg).await.map_err(|e| format!("{e:#}"));
                let _ = tx.send(Bg::Voice(result));
            });
        } else {
            match voice::Recorder::start(&self.cfg.voice, &self.paths) {
                Ok(rec) => self.recorder = Some(rec),
                Err(e) => self.flash(format!("{e:#}")),
            }
        }
        self.dirty = true;
    }

    async fn command(&mut self, line: &str) {
        let (cmd, arg) = line.split_once(char::is_whitespace).map(|(c, a)| (c, a.trim())).unwrap_or((line, ""));
        let need_session = |app: &mut App| -> Option<String> {
            let id = app.sid();
            if id.is_none() {
                app.flash("no session open yet");
            }
            id
        };
        quick::ran(&mut self.quick_recent, cmd);
        match cmd {
            "/help" | "/?" => {
                self.overlay = Overlay::Help(help::Help::new());
            }
            "/quit" | "/exit" | "/q" => self.quit = true,
            "/budget" => match &self.goal {
                Some(g) if !matches!(g.status.as_str(), "completed" | "cancelled") => self.overlay = Overlay::Budget { goal: g.id.clone(), sel: 1 },
                _ => self.flash("there is no goal at work in this session"),
            },
            "/cleargoal" => {
                // The slate clean: what is unfinished in this directory's plan is dropped, a goal
                // this session is working on is cancelled, and the panel forgets what it was showing.
                if self.run_state == "running" {
                    let stop = self.keys.label(Action::Interrupt);
                    self.flash(format!("it is working: {stop} to interrupt, then /cleargoal"));
                    return;
                }
                let goal = self.goal.as_ref().filter(|g| matches!(g.status.as_str(), "active" | "blocked" | "paused")).map(|g| g.id.clone());
                if let Some(id) = goal {
                    if let Err(e) = self.conn.call(Command::GoalAction { id, action: "cancel".into() }).await {
                        self.error(format!("{e:#}"));
                        return;
                    }
                }
                let cwd = self.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| self.cwd.clone());
                match self.conn.call(Command::WorkClear { cwd }).await {
                    Ok(said) => {
                        let dropped = said["dropped"].as_array().map(|a| a.len()).unwrap_or(0);
                        let here = crate::work::load(&self.store, Some(&self.project())).unwrap_or_default();
                        self.work_cleared.extend(here.iter().filter(|i| i.parent.is_none()).map(|i| i.id.clone()));
                        self.set_work(here);
                        self.goal = None;
                        self.objective_cleared = self.objective().map(|(_, msg, _)| msg);
                        self.milestones.clear();
                        self.panel_focus = false;
                        self.flash(match dropped {
                            0 => "cleared: nothing was unfinished".to_string(),
                            1 => "cleared: 1 unfinished item dropped; what was done stays on record".to_string(),
                            n => format!("cleared: {n} unfinished items dropped; what was done stays on record"),
                        });
                    }
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            "/new" | "/clearsession" => {
                self.session = None;
                self.goal = None;
                self.work_anchors.clear();
                self.milestones.clear();
                self.agents.clear();
                self.back_to = None;
                self.panel_focus = false;
                self.entries.clear();
                self.stream.clear();
                self.run_state = "idle".into();
                self.approvals.clear();
                self.flash("new session: it is created when you send the first message");
            }
            // The screen only: the session and everything it holds are kept, and come
            // back with /resume or a restart. What is said meanwhile still arrives.
            "/clear" => {
                self.entries.clear();
                self.stream.clear();
                self.stream_thinking.clear();
                self.milestones.clear();
                self.objective_cleared = None;
                self.scroll = 0;
                self.panel_focus = false;
                self.flash("cleared: the screen only; the session keeps everything, and /resume or a restart brings it back");
            }
            "/sessions" => self.open_sessions(),
            "/resume" => {
                if arg.is_empty() {
                    self.open_sessions();
                } else if let Err(e) = self.attach(arg).await {
                    self.error(format!("{e:#}"));
                }
            }
            // With nothing to achieve it lists the goals there are. `/goals` is its old name.
            "/goals" => self.open_goals(),
            "/goal" if arg.is_empty() => self.open_goals(),
            "/goal" => {
                let added = self.conn.call(Command::GoalAdd { objective: arg.to_string(), cwd: self.cwd.clone(), model: None }).await;
                match added {
                    Ok(v) => {
                        let sid = v["session"]["id"].as_str().unwrap_or_default().to_string();
                        if let Err(e) = self.attach(&sid).await {
                            self.error(format!("{e:#}"));
                        }
                        self.note("goal started: the agent keeps working on it whether or not this window is open");
                    }
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            "/pause" => self.interrupt().await,
            "/continue" | "/c" => {
                let Some(sid) = need_session(self) else { return };
                match self.conn.call(Command::Resume { session: sid }).await {
                    Ok(v) if v["resumed"] == "goal" => self.note("goal resumed"),
                    Ok(_) => {}
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            "/resend" => self.resend_prompt(arg).await,
            "/compact" => {
                let Some(sid) = need_session(self) else { return };
                self.background("compact", Command::Compact { session: sid });
            }
            "/auto" | "/ask" => {
                let mode = cmd.trim_start_matches('/').to_string();
                let Some(sid) = self.sid() else {
                    self.flash(format!("the next session will start in {mode} mode"));
                    self.pending_mode = Some(mode);
                    return;
                };
                match self.conn.call(Command::SetMode { session: sid, mode: mode.clone() }).await {
                    Ok(_) => {
                        self.refresh_session().await;
                        self.flash(if mode == "auto" { "tools now run without asking in this session" } else { "tools now ask before running in this session" });
                    }
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            "/model" | "/models" => {
                // A complete `provider/model-id` switches at once; anything else opens the list.
                let provider = arg.split_once('/').map(|(p, _)| p).unwrap_or_default();
                if self.cfg.providers.contains_key(provider) && !arg.contains(char::is_whitespace) {
                    self.apply_model(Target::Session, arg.to_string()).await;
                } else {
                    self.fetch_models(PickerView::Models { only: None, filter: arg.to_string() });
                }
            }
            "/provider" | "/providers" => {
                if arg.is_empty() {
                    self.fetch_models(PickerView::Providers);
                } else {
                    self.fetch_models(PickerView::Models { only: Some(arg.to_string()), filter: String::new() });
                }
            }
            "/reload" => match self.conn.call(Command::Reload).await {
                Ok(_) => {
                    if let Ok(cfg) = Config::load(&self.paths) {
                        self.cfg = cfg;
                    }
                    self.check_vault();
                    // The providers may be other ones now: the bar asks again what they offer.
                    self.quick_models = None;
                    self.flash("configuration reloaded");
                }
                Err(e) => self.error(format!("{e:#}")),
            },
            "/title" => {
                let Some(sid) = need_session(self) else { return };
                if !arg.is_empty() && self.store.set_title(&sid, arg).is_ok() {
                    self.refresh_session().await;
                }
            }
            "/memory" | "/mem" => {
                let scopes = match &self.session {
                    Some(s) => context::scopes_for(s),
                    None => vec!["global".to_string(), context::project_scope(&self.cwd)],
                };
                let state = crate::memory::refresh(&self.store, &self.cfg, &self.paths);
                let found = if arg.is_empty() { self.store.memory_list(&scopes, 200) } else { self.store.memory_search(arg, &scopes, 30) };
                let mut lines = Vec::new();
                let root = crate::memory::root(&self.cfg, &self.paths);
                lines.push(format!("Notes in {} (edit them with any editor)", root.dir.display()));
                if !state.available {
                    lines.push(format!("Not reachable right now: showing the index's copy. {}", state.why));
                }
                lines.extend(state.problems.iter().map(|p| format!("! {p}")));
                lines.push(String::new());
                let preamble = lines.len();
                for m in found.unwrap_or_default() {
                    let scope = m.scope.split(':').next().unwrap_or("").to_string();
                    lines.push(format!("#{}  [{} · {}]  {}", m.id, scope, m.kind, m.title));
                    lines.extend(m.body.trim().lines().map(|l| format!("    {l}")));
                    lines.push(String::new());
                }
                if lines.len() == preamble {
                    lines.push("Nothing here yet. /remember <text> saves a global memory; the agent saves its own as it learns.".into());
                }
                self.overlay = Overlay::Text { title: "memory".into(), lines, scroll: 0 };
            }
            "/remember" => {
                if arg.is_empty() {
                    self.flash("usage: /remember <something that should always be known>");
                    return;
                }
                let sid = self.sid();
                let title = first_line(arg, 60);
                let entry = crate::memory::Entry { scope: "global", kind: "user", title: &title, body: arg, source: sid.as_deref() };
                let saved = crate::memory::save(&self.store, &self.cfg, &self.paths, &entry);
                match saved {
                    Ok(s) if s.held => self.note(format!("remembered as #{} (held: the memory folder is not reachable right now)", s.id)),
                    Ok(s) => self.note(format!("remembered as #{}; new sessions will see it", s.id)),
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            "/forget" => match arg.trim_start_matches('#').parse::<i64>() {
                Ok(id) => match crate::memory::delete(&self.store, &self.cfg, &self.paths, id) {
                    Ok(true) => self.note(format!("forgot #{id}")),
                    _ => self.flash(format!("there is no memory #{id}")),
                },
                Err(_) => self.flash("usage: /forget <id>"),
            },
            "/agents" => {
                if self.my_agents().is_empty() {
                    self.flash("no subagents in this session; the agent spawns them for independent pieces of work");
                } else {
                    let first_active = self.my_agents().iter().position(|a| a.active()).unwrap_or(0);
                    self.overlay = Overlay::Agents { sel: first_active };
                }
            }
            "/keys" => self.want_keys = true,
            "/vault" => self.open_vault(),
            "/config" => self.open_config(),
            "/mcp" => self.open_mcp(),
            "/ssh" => match arg.split_whitespace().collect::<Vec<_>>().as_slice() {
                [] => self.open_ssh(),
                ["off" | "local" | "home"] if self.on_host().is_some() => self.come_home().await,
                ["off" | "local" | "home"] => self.flash("this session already works on this machine"),
                [_, ..] if self.run_state == "running" => self.flash("it is working: move it to another machine between turns"),
                [host] => {
                    self.flash(format!("reaching {host}…"));
                    self.reach_host(host, "", true);
                }
                [host, dir] => {
                    self.flash(format!("reaching {host}…"));
                    self.reach_host(host, dir, true);
                }
                _ => self.flash("/ssh <host> [directory] works on a host, /ssh off comes back, /ssh alone lists them"),
            },
            "/packs" => self.overlay = Overlay::Packs(packs::PacksView::new(self.paths.clone())),
            "/phone" => self.phone(arg).await,
            "/doctor" => self.open_doctor(),
            // By the name it had before, too.
            "/kubenodes" | "/k8snodes" => self.open_k8s(),
            "/kubeconfig" => {
                if arg.is_empty() {
                    self.open_kube();
                } else {
                    self.keep_kube(arg);
                }
            }
            "/theme" => {
                let names = theme::names();
                if arg.is_empty() {
                    let sel = names.iter().position(|n| *n == theme::current()).unwrap_or(0);
                    self.overlay = Overlay::Themes { sel, before: theme::current().to_string() };
                } else if names.contains(&arg.to_lowercase().as_str()) {
                    self.keep_theme(&arg.to_lowercase());
                } else {
                    self.flash(format!("there is no theme called {arg}: /theme lists them"));
                }
            }
            "/daemonrestart" => {
                self.flash("restarting the daemon…");
                self.want_restart = true;
            }
            // By the name of the command that does it in a terminal, too.
            "/wizard" | "/setup" => self.want_setup = true,
            "/back" => self.back().await,
            "/cd" => {
                if arg.is_empty() {
                    let dir = self.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_else(|| self.cwd.clone());
                    self.flash(format!("working in {dir}; /cd <directory> moves this session"));
                    return;
                }
                let Some(sid) = self.sid() else {
                    // No session yet: the next one starts there. On a host, the host says whether it is a directory.
                    if let Some((host, dir)) = crate::remote::split(&self.cwd) {
                        self.reach_host(host, &crate::remote::resolve(dir, arg), true);
                        return;
                    }
                    let target = crate::tools::resolve(&self.cwd, arg);
                    if target.is_dir() {
                        self.cwd = std::fs::canonicalize(&target).unwrap_or(target).to_string_lossy().into_owned();
                        let here = crate::work::load(&self.store, Some(&self.project())).unwrap_or_default();
                        self.set_work(here);
                        self.flash(format!("the next session will work in {}", self.cwd));
                    } else {
                        self.flash(format!("{} is not a directory", target.display()));
                    }
                    return;
                };
                match self.conn.call(Command::SetDir { session: sid.clone(), dir: arg.to_string() }).await {
                    // Reopen it: the header, the project's work and its anchors all follow the directory.
                    Ok(_) => {
                        if let Err(e) = self.attach(&sid).await {
                            self.error(format!("{e:#}"));
                        }
                    }
                    Err(e) => self.error(format!("{e:#}")),
                }
            }
            "/voice" => self.toggle_voice(),
            "/panel" => {
                self.panel_hidden = !self.panel_hidden;
                self.panel_focus = false;
            }
            "/files" => self.toggle_files(),
            "/logs" => {
                // This session's lines if there is one, everything if not; `/logs errors` opens on the errors.
                let min = match arg.trim() {
                    "errors" | "error" | "e" => 3,
                    "warnings" | "warn" | "w" => 2,
                    _ => 0,
                };
                self.logs = Some(LogView { min, mine: self.session.is_some(), find: String::new(), typing: false, wrap: true });
                self.relog();
            }
            "/trace" => {
                self.logs = None;
                self.file_view = None;
                if self.session.is_none() {
                    self.flash("no session open yet");
                    return;
                }
                let working = self.run_state == "running";
                self.trace = Some(TraceView {
                    spans: Vec::new(),
                    notes: Default::default(),
                    folded: Default::default(),
                    sel: 0,
                    scroll: 0,
                    failed_only: false,
                    follow: working,
                    loaded: Instant::now(),
                    version: 0,
                    detail: Default::default(),
                });
                self.trace_load();
                self.overlay = Overlay::Trace;
            }
            "/stats" | "/usage" => {
                self.logs = None;
                self.file_view = None;
                let cmd = match cmd {
                    "/trace" => "/trace",
                    "/usage" => "/usage",
                    _ => "/stats",
                };
                let Some(lines) = self.live_lines(cmd) else {
                    self.flash("no session open yet");
                    return;
                };
                let title = match cmd {
                    "/trace" => "what this session did",
                    "/usage" => "tokens this session has used",
                    _ => "time and tokens in this session",
                };
                // While it is working, open on the latest steps and keep up with them.
                let working = self.run_state == "running";
                self.live_view = Some((cmd, Instant::now(), working));
                self.overlay = Overlay::Text { title: title.into(), scroll: if working { lines.len() } else { 0 }, lines };
            }
            other => match complete::pack_command(other) {
                Some(pc) => self.open_pack(pc, arg),
                None => self.flash(format!("unknown command {other}; /help lists them")),
            },
        }
        self.dirty = true;
    }

    /// Open the window for a pack's command: call its tool with what was typed after it.
    fn open_pack(&mut self, pc: &crate::pack::PackCommand, arg: &str) {
        let call = packview::Call { server: pc.server.clone(), tool: pc.tool.clone(), input: pc.input_for(arg) };
        let title = if arg.is_empty() { pc.name.clone() } else { format!("{} {arg}", pc.name) };
        let (view, act) = packview::PackView::new(title, call);
        self.overlay = Overlay::Pack(view);
        self.pack_act(act);
    }

    /// Do what the pack window asked for.
    fn pack_act(&mut self, act: packview::Act) {
        match act {
            packview::Act::Nothing => {}
            packview::Act::Close => self.overlay = Overlay::None,
            packview::Act::Call { id, call } => {
                let Overlay::Pack(view) = &self.overlay else { return };
                let window = view.window;
                let (tx, conn) = (self.bg_tx.clone(), self.conn.clone());
                tokio::spawn(async move {
                    let result = conn.call(Command::McpCall { server: call.server, tool: call.tool, input: call.input }).await.map_err(|e| format!("{e:#}"));
                    let _ = tx.send(Bg::Pack(window, id, result));
                });
            }
        }
    }

    // ---- input ------------------------------------------------------------

    /// Bring up the super bar. Not over a window or a question that is waiting for its own keys.
    fn open_quick(&mut self) {
        if !matches!(self.overlay, Overlay::None) || !self.approvals.is_empty() || self.quick.is_some() {
            return;
        }
        self.quick = Some(quick::Bar::open(&self.quick_recent));
        self.quick_raw = Some(String::new());
        self.quick_key = None;
        self.quick_second = None;
        self.quick_since = Instant::now();
        self.tell_quick();
        self.dirty = true;
    }

    /// The quick bar is still sliding out, and wants drawing again before anything happens.
    fn sliding(&self) -> bool {
        self.quick.is_some() && self.quick_since.elapsed() < self.quick_slide
    }

    /// The slash that came under the open bar has had nothing on its heels: it was a second
    /// tap, and no key held down.
    fn second_tap_due(&mut self) {
        if self.quick_second.is_some_and(|at| self.now().saturating_duration_since(at) >= quick::HELD) {
            self.second_tap();
        }
    }

    /// The slash tapped a second time puts the bar away and is typed, so that twice is the
    /// character itself. With letters typed into the bar this is more of something written
    /// by hand, `/etc/hosts`: they go back into the input ahead of it.
    fn second_tap(&mut self) {
        if self.quick_second.take().is_none() {
            return;
        }
        let written = self.quick_restore(false);
        self.close_quick();
        // What goes on after it is typing, not a held key.
        self.slashes.typed();
        if let Some(written) = written {
            self.input.set(written);
        }
        self.input.insert("/");
        self.dirty = true;
    }

    fn close_quick(&mut self) {
        self.quick_second = None;
        if self.quick.take().is_some() {
            // The key may still be down: what it goes on repeating is not typing.
            self.slashes.closed(self.now());
            // A theme only tried on goes back.
            self.preview_theme();
            self.dirty = true;
        }
    }

    /// Tell the bar which commands do not apply as things stand and why, and what state the
    /// others are in, for the line under its strip.
    fn tell_quick(&mut self) {
        if self.quick.is_none() {
            return;
        }
        let mut off: Vec<(&str, &str)> = Vec::new();
        let running = self.run_state == "running";
        let goal = self.goal.as_ref().map(|g| g.status.as_str()).unwrap_or_default();
        match &self.session {
            None => off.extend(["/continue", "/resend", "/compact", "/title", "/pause"].map(|name| (name, "no session yet"))),
            Some(_) => {
                if !running && goal != "active" {
                    off.push(("/pause", "nothing is running"));
                }
                if running && !matches!(goal, "paused" | "blocked") {
                    off.push(("/continue", "already working"));
                    off.push(("/resend", "already working"));
                }
            }
        }
        if !self.session.as_ref().is_some_and(|s| s.parent_id.is_some()) {
            off.push(("/back", "only inside a subagent"));
        }
        let mode = match &self.session {
            Some(s) => s.perm_mode.clone(),
            None => self.pending_mode.clone().unwrap_or_else(|| self.cfg.permissions.mode.clone()),
        };
        let model = self.model_in_use();
        let mut state: Vec<(&str, String)> = vec![
            ("/model", format!("now {model}")),
            ("/provider", format!("now {}", model.split('/').next().unwrap_or_default())),
            ("/theme", format!("now {}", theme::current())),
            ("/kubeconfig", format!("now {}", crate::k8s::label(crate::k8s::chosen().as_ref()))),
            ("/panel", if self.panel_hidden { "hidden now" } else { "showing now" }.to_string()),
            ("/files", if self.files_visible { "showing now" } else { "hidden now" }.to_string()),
            ("/cd", format!("now in {}", self.short_cwd(40))),
            (if mode == "auto" { "/auto" } else { "/ask" }, "on now".to_string()),
            ("/vault", match self.vault {
                Some((true, _)) => "connected",
                Some((false, _)) => "out of reach",
                None => "none set",
            }
            .to_string()),
        ];
        if self.recorder.is_some() {
            state.push(("/voice", "recording now".to_string()));
        } else if self.transcribing {
            state.push(("/voice", "writing down what was said".to_string()));
        }
        if let Some(s) = self.session.as_ref().filter(|s| !s.title.is_empty()) {
            state.push(("/title", format!("now {}", first_line(&s.title, 40))));
        }
        let off = off.into_iter().filter_map(|(name, why)| Some((quick::find(name)?, why.to_string()))).collect();
        let state = state.into_iter().filter_map(|(name, what)| Some((quick::find(name)?, what))).collect();
        if let Some(bar) = &mut self.quick {
            bar.told(off, state);
        }
    }

    /// While the bar shows the themes, the one lit is tried on; when it stops showing them
    /// the one that was in force comes back, unless another was picked and kept meanwhile.
    fn preview_theme(&mut self) {
        let trying = self
            .quick
            .as_ref()
            .and_then(|bar| bar.choosing())
            .filter(|(cmd, _)| complete::commands()[*cmd].name == "/theme")
            .map(|(_, name)| name.map(str::to_string));
        let want = match trying {
            Some(name) => {
                let before = self.quick_theme.get_or_insert_with(|| theme::current().to_string()).clone();
                name.unwrap_or(before)
            }
            None => match self.quick_theme.take() {
                Some(before) => before,
                None => return,
            },
        };
        if theme::current() != want {
            theme::set(&want);
            self.dirty = true;
        }
    }

    /// Put the choices of command `cmd` on the bar's strip: the themes, the providers, the
    /// models (asked for the first time, and kept), what /logs can open on.
    fn quick_choices(&mut self, cmd: usize) {
        // Before the bar has been drawn there is only the window's width to go by.
        let width = if self.quick_at.width > 0 { self.quick_at.width } else { self.last_width.saturating_sub(2).max(1) } as usize;
        let in_use = self.model_in_use();
        let (items, current, waiting): (Vec<String>, Option<String>, bool) = match complete::commands()[cmd].name {
            "/theme" => (theme::names().into_iter().map(str::to_string).collect(), Some(theme::current().to_string()), false),
            "/logs" => (vec!["errors".into(), "warnings".into()], None, false),
            "/provider" => (self.cfg.providers.keys().cloned().collect(), in_use.split('/').next().map(str::to_string), false),
            "/model" => match &self.quick_models {
                Some(models) => (models.clone(), Some(in_use), false),
                None => {
                    let tx = self.bg_tx.clone();
                    let conn = self.conn.clone();
                    tokio::spawn(async move {
                        let result = conn.call(Command::Models).await.map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Bg::QuickModels(result));
                    });
                    (Vec::new(), Some(in_use), true)
                }
            },
            _ => return,
        };
        if let Some(bar) = &mut self.quick {
            bar.choose(width, cmd, items, current, waiting);
        }
    }

    /// Pick what is lit in the bar. A command with choices of its own puts them on the strip;
    /// one that takes something is put in the input, to be told what and sent with enter as
    /// if typed by hand; one that takes nothing, and a choice, runs.
    async fn pick_quick(&mut self) {
        let Some(bar) = &self.quick else { return };
        match bar.picked() {
            quick::Pick::Nothing => {}
            quick::Pick::Choices(cmd) => self.quick_choices(cmd),
            quick::Pick::Fill(start) => {
                self.close_quick();
                self.input.set(start);
            }
            quick::Pick::Run(line) => {
                self.close_quick();
                self.command(&line).await;
            }
        }
    }

    /// What the mouse and the keys do while the bar is up. True when the bar took the
    /// event; anything it does not know closes it and goes on to where it would have gone.
    async fn quick_event(&mut self, ev: &TermEvent) -> bool {
        if self.quick.is_none() {
            return false;
        }
        self.tell_quick();
        let took = self.quick_does(ev).await;
        self.preview_theme();
        took
    }

    /// The time, for telling a key held down from a key tapped twice.
    fn now(&self) -> Instant {
        Instant::now() + self.clock
    }

    /// What goes back into the input when a key the bar does not know puts it away: the key
    /// that brought the bar up and the letters typed into it since. `/goal fix the tests`
    /// typed straight through opens the bar on its slash and jumps about in it on `goal`,
    /// and at the space is a command written by hand after all. Nothing once the bar has
    /// been moved about in, or while it shows a command's choices; and with nothing typed
    /// into it, only where `typing` says the key that follows is itself a character.
    fn quick_restore(&self, typing: bool) -> Option<String> {
        let raw = self.quick_raw.as_ref()?;
        if self.quick.as_ref().is_none_or(|bar| bar.choosing().is_some()) || (raw.is_empty() && !(typing && self.quick_key.is_some())) {
            return None;
        }
        let mut written: String = self.quick_key.into_iter().collect();
        written.push_str(raw);
        Some(written)
    }

    async fn quick_does(&mut self, ev: &TermEvent) -> bool {
        let width = self.quick_at.width.max(1) as usize;
        let Some(bar) = &mut self.quick else { return false };
        match ev {
            TermEvent::Mouse(m) => {
                let at = Position { x: m.column, y: m.row };
                let col = m.column.saturating_sub(self.quick_at.x) as usize;
                let tab = self.quick_tabs.iter().find(|(r, _)| r.contains(at)).map(|(_, g)| *g);
                // The drawer whole: its frame as well as what is inside it.
                let inner = self.quick_at;
                let drawer = Rect { x: inner.x.saturating_sub(1), y: inner.y.saturating_sub(1), width: inner.width + 2, height: inner.height + 1 };
                match m.kind {
                    MouseEventKind::Moved | MouseEventKind::Drag(_) => {
                        let was = bar.mark();
                        match tab {
                            // Over a section's name on the frame, that section shows.
                            Some(g) if g != was.0 => bar.show_section(width, g),
                            Some(_) => {}
                            None => {
                                bar.point(width, col);
                            }
                        }
                        self.dirty |= bar.mark() != was;
                    }
                    MouseEventKind::Down(MouseButton::Left) if tab.is_some() => {
                        bar.show_section(width, tab.unwrap_or_default());
                        self.dirty = true;
                    }
                    // A click on the strip picks what is under it; on the rest of the drawer
                    // it does nothing, and anywhere else it puts the bar away.
                    MouseEventKind::Down(MouseButton::Left) if inner.contains(at) => {
                        if bar.point(width, col) {
                            self.pick_quick().await;
                        }
                        self.dirty = true;
                    }
                    MouseEventKind::Down(_) if drawer.contains(at) => {}
                    MouseEventKind::Down(_) => self.close_quick(),
                    MouseEventKind::Up(_) => {}
                    // The wheel still scrolls the conversation behind it.
                    _ => return false,
                }
                true
            }
            // The bar's own key again puts it away; a plain one is then typed, so that twice
            // is the character itself. What goes on after it is typing, not a held key.
            TermEvent::Key(key) if key.kind != KeyEventKind::Release && self.keys.action(key) == Some(Action::Super) => {
                // The key held down, still repeating under the open bar, is not a second tap.
                if key.code == KeyCode::Char('/') && plain_key(key) {
                    // A slash is not acted on at once. The first repeat of a key held down
                    // comes after the keyboard's wait and looks like a second tap: taken for
                    // one, it put the bar away, and the repeat behind it brought the bar up
                    // again. So it waits a moment for that repeat, which shows the key never
                    // came up; with none, it was a tap.
                    self.quick_second = (!self.slashes.repeating()).then(|| self.now());
                    return true;
                }
                // With letters typed into the bar this is more of something written by hand,
                // `/etc/hosts`: they go back into the input ahead of it.
                let written = self.quick_restore(false);
                self.close_quick();
                if let (true, KeyCode::Char(c)) = (plain_key(key), key.code) {
                    self.slashes.typed();
                    if let Some(written) = written {
                        self.input.set(written);
                    }
                    let mut buf = [0u8; 4];
                    self.input.insert(c.encode_utf8(&mut buf));
                }
                true
            }
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                // Moved about in with the arrows, the bar is being used as a bar: what was
                // typed into it was for it.
                if matches!(key.code, KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab) {
                    self.quick_raw = None;
                }
                match key.code {
                    KeyCode::Left => bar.step(width, false),
                    KeyCode::Right => bar.step(width, true),
                    // Up and down go from section to section; from a command's choices, back
                    // to the commands.
                    KeyCode::Up | KeyCode::BackTab => {
                        if !bar.back(width) {
                            bar.turn(width, false);
                        }
                    }
                    KeyCode::Down | KeyCode::Tab => {
                        if !bar.back(width) {
                            bar.turn(width, true);
                        }
                    }
                    KeyCode::Enter if bar.sel().is_some() => self.pick_quick().await,
                    KeyCode::Esc => {
                        if !bar.back(width) {
                            self.close_quick();
                        }
                    }
                    KeyCode::Backspace if bar.choosing().is_some() => {
                        bar.back(width);
                    }
                    // A letter jumps to what it spells or finds, and a digit to its section.
                    KeyCode::Char(c)
                        if c.is_ascii_alphanumeric()
                            && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                            && bar.jump(width, c, Instant::now()) =>
                    {
                        // Kept as typed, in case this is a command being written by hand; a
                        // digit went to a section, which is the bar being used as a bar.
                        match (&mut self.quick_raw, c.is_ascii_alphabetic()) {
                            (Some(raw), true) => raw.push(c),
                            _ => self.quick_raw = None,
                        }
                    }
                    // Anything else goes on as if the bar had not been there: what was typed
                    // into it is put in the input, and this key after it.
                    _ => {
                        let typing = plain_key(key);
                        let written = self.quick_restore(typing);
                        self.close_quick();
                        if typing {
                            // It is typing, and no key held down: the next slash is a slash.
                            self.slashes.typed();
                        }
                        if let Some(written) = written {
                            self.input.set(written);
                        }
                        return false;
                    }
                }
                self.dirty = true;
                true
            }
            TermEvent::Paste(_) => {
                self.close_quick();
                false
            }
            _ => false,
        }
    }

    async fn on_term(&mut self, ev: TermEvent) {
        // A slash from a key still held down after the quick bar closed is thrown away, before
        // it can be typed into the input or into whatever window the bar opened.
        if let TermEvent::Key(key) = &ev
            && key.kind != KeyEventKind::Release
            && key.code == KeyCode::Char('/')
            && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && self.slashes.seen(self.now())
        {
            return;
        }
        if let TermEvent::Key(key) = &ev
            && key.kind != KeyEventKind::Release
            && key.code != KeyCode::Char('/')
        {
            self.slashes.other();
        }
        // A key after the slash that was waiting to be told from a held one: unless it is that
        // key repeating, the slash was a tap, and comes first.
        let held = matches!(&ev, TermEvent::Key(key) if key.code == KeyCode::Char('/') && self.slashes.repeating());
        if !held && matches!(&ev, TermEvent::Paste(_) | TermEvent::Key(KeyEvent { kind: KeyEventKind::Press | KeyEventKind::Repeat, .. })) {
            self.second_tap();
        }
        if self.quick_event(&ev).await {
            return;
        }
        if self.unselect(&ev) {
            return;
        }
        match ev {
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => self.on_key(key).await,
            TermEvent::Paste(text) => {
                if matches!(self.overlay, Overlay::None) && self.approvals.is_empty() {
                    // Files dragged onto the terminal arrive as a paste of their paths.
                    match crate::attach::dropped(&text) {
                        Some(paths) => self.input.insert(&crate::attach::as_input(&paths)),
                        None => {
                            // A multi-line paste is a chip. The pointer may already be over the input.
                            self.input.insert_paste(&text);
                            if let Some((x, y)) = self.mouse_at {
                                self.note_pointer(x, y);
                            }
                        }
                    }
                }
            }
            TermEvent::Mouse(m) => {
                self.mouse_at = Some((m.column, m.row));
                match m.kind {
                    MouseEventKind::ScrollUp => self.scroll_by(3),
                    MouseEventKind::ScrollDown => self.scroll_by(-3),
                    MouseEventKind::Down(MouseButton::Left) => {
                        if !self.prompt_click(m.column, m.row).await {
                            self.click(m.column, m.row);
                            self.press(m.column, m.row);
                        }
                    }
                    MouseEventKind::Drag(MouseButton::Left) if self.drag(m.column, m.row) => {}
                    MouseEventKind::Up(MouseButton::Left) if self.release() => {}
                    MouseEventKind::Moved => {
                        self.note_pointer(m.column, m.row);
                        return;
                    }
                    _ => return,
                }
            }
            TermEvent::Resize(..) => {}
            _ => return,
        }
        self.dirty = true;
    }

    /// A left click: a code block's `[Copy]` tag when no window is open, a
    /// node's box in the /kubenodes window when it is.
    fn click(&mut self, column: u16, row: u16) {
        if matches!(self.overlay, Overlay::K8s(_)) {
            self.click_k8s(column, row);
        } else if let Overlay::Kube { rows, sel } = &mut self.overlay {
            // A click on a context goes to it; a click on the one the cursor is on chooses it.
            let (at, first) = self.kube_at;
            if at.contains(Position { x: column, y: row }) {
                let hit = first + (row - at.y) as usize;
                if hit == *sel {
                    let chosen = rows[hit].label.clone();
                    self.overlay = Overlay::None;
                    self.keep_kube(&chosen);
                } else if hit < rows.len() {
                    *sel = hit;
                }
            }
        } else if matches!(self.overlay, Overlay::None) {
            // The cluster strip in the side panel pops out into the window.
            if self.k8s_strip_at.is_some_and(|r| r.contains(ratatui::layout::Position { x: column, y: row })) {
                self.open_k8s();
                return;
            }
            // The super tab on the input's frame brings the quick bar up, as holding `/` does.
            if self.quick_tab.contains(Position { x: column, y: row }) {
                self.open_quick();
                return;
            }
            self.click_copy(column, row);
        }
    }

    /// A left click on `[copy]` or `[retry]` under a prompt. True when that was the click,
    /// so it is not also the start of a selection.
    async fn prompt_click(&mut self, column: u16, row: u16) -> bool {
        if !matches!(self.overlay, Overlay::None) {
            return false;
        }
        let Some(hit) = self.prompt_at(column, row).cloned() else { return false };
        match hit {
            PromptHit::Copy(text) => match clipboard::write_clipboard(&text) {
                Ok(()) => self.flash("copied the prompt"),
                Err(e) => self.flash(format!("copy failed: {e}")),
            },
            PromptHit::Retry(text) => self.resend_prompt(&text).await,
        }
        true
    }

    /// Ask again for `text`, or for the last prompt that got no reply when it is empty.
    async fn resend_prompt(&mut self, text: &str) {
        let Some(sid) = self.sid() else {
            self.flash("no session open yet");
            return;
        };
        match self.conn.call(Command::Resend { session: sid, text: text.to_string() }).await {
            Ok(v) => {
                if let Some(said) = v["resent"].as_str() {
                    self.flash(said);
                }
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    /// A left click on a code block's `[Copy]` tag sends the block's text to the clipboard.
    fn click_copy(&mut self, column: u16, row: u16) {
        let Some(text) = self.copy_at(column, row) else { return };
        match clipboard::write_clipboard(text) {
            Ok(()) => self.flash("copied code block to the clipboard"),
            Err(e) => self.flash(format!("copy failed: {e}")),
        }
    }

    /// The place in the laid-out conversation under a screen cell. `pulled` is for a drag
    /// that has left the text: it is held to the nearest cell still on it.
    fn spot_at(&self, column: u16, row: u16, pulled: bool) -> Option<Spot> {
        let at = self.text_at;
        let open = self.cfg.tui.mouse && matches!(self.overlay, Overlay::None) && self.approvals.is_empty() && self.quick.is_none();
        if !open || at.is_empty() || self.drawn.0 == 0 || (!pulled && !at.contains(Position { x: column, y: row })) {
            return None;
        }
        let row = row.clamp(at.y, at.bottom() - 1);
        let column = column.clamp(at.x, at.right() - 1);
        Some(((self.text_top + (row - at.y) as usize).min(self.drawn.0 - 1), column - at.x))
    }

    /// The left button going down on the conversation: the start of a selection, should
    /// the pointer move before it comes up. A second press in the same cell takes the word
    /// there and a third the whole line, each copied at once.
    fn press(&mut self, column: u16, row: u16) {
        self.select = None;
        let Some(spot) = self.spot_at(column, row, false) else {
            self.presses = None;
            return;
        };
        let now = self.now();
        let count = match self.presses {
            Some((when, cell, n)) if cell == (column, row) && now.duration_since(when) < Duration::from_millis(400) => n % 3 + 1,
            _ => 1,
        };
        self.presses = Some((now, (column, row), count));
        // A tag or a mark has its own click, and has just had it.
        if count == 1 || self.copy_at(column, row).is_some() {
            self.select = Some(Selection { anchor: spot, head: spot, held: true, shown: false });
            return;
        }
        let laid = self.lay_transcript(self.text_at.width as usize, None);
        let picked = if count == 2 { select::word_at(&laid.lines, &laid.marks, spot) } else { select::line_at(&laid.lines, &laid.marks, spot) };
        if let Some((anchor, head)) = picked {
            self.select = Some(Selection { anchor, head, held: false, shown: true });
            self.copy_selection();
        }
    }

    /// The pointer moving with the button down: the selection reaches to it. Past the top
    /// or the bottom of the conversation, the page follows. True when anything changed.
    fn drag(&mut self, column: u16, row: u16) -> bool {
        if !self.select.as_ref().is_some_and(|s| s.held) {
            return false;
        }
        let step: i64 = if row < self.text_at.y {
            1
        } else if row >= self.text_at.bottom() {
            -1
        } else {
            0
        };
        let Some(mut spot) = self.spot_at(column, row, true) else { return false };
        if step != 0 {
            // The page has not been drawn since it moved: reach a line further, as it will be.
            self.scroll_by(step);
            spot.0 = if step > 0 { spot.0.saturating_sub(1) } else { (spot.0 + 1).min(self.drawn.0 - 1) };
        }
        let Some(sel) = &mut self.select else { return false };
        if sel.head == spot && step == 0 {
            return false;
        }
        sel.head = spot;
        sel.shown |= spot != sel.anchor;
        true
    }

    /// The button coming up: what was dragged over goes to the clipboard, and stays lit
    /// until the next click or key. True when anything changed.
    fn release(&mut self) -> bool {
        let Some(sel) = &mut self.select else { return false };
        if !sel.held {
            return false;
        }
        sel.held = false;
        if !sel.shown {
            self.select = None;
            return false;
        }
        self.copy_selection();
        true
    }

    /// The text the selection takes in, as it was written.
    fn selected_text(&mut self) -> Option<String> {
        let span = self.select.as_ref().filter(|s| s.shown)?.span();
        let laid = self.lay_transcript(self.text_at.width as usize, None);
        Some(select::text(&laid.lines, &laid.marks, span)).filter(|text| !text.is_empty())
    }

    fn copy_selection(&mut self) {
        let Some(text) = self.selected_text() else {
            self.select = None;
            self.dirty = true;
            return;
        };
        let lines = text.lines().count();
        let what = match (lines, text.chars().count()) {
            (2.., _) => format!("{lines} lines"),
            (_, 1) => "1 character".to_string(),
            (_, n) => format!("{n} characters"),
        };
        match clipboard::write_clipboard(&text) {
            Ok(()) => self.flash(format!("copied {what} to the clipboard")),
            Err(e) => self.flash(format!("copy failed: {e}")),
        }
    }

    /// A key, a paste or a new size lets go of the selection: what it was laid over may
    /// be about to move. Esc and the interrupt key do only that, and are used up: the key
    /// a hand goes to after selecting must not stop the agent. True when the event is spent.
    fn unselect(&mut self, ev: &TermEvent) -> bool {
        let key = match ev {
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => Some(key),
            TermEvent::Paste(_) | TermEvent::Resize(..) => None,
            _ => return false,
        };
        let Some(sel) = self.select.take() else { return false };
        self.dirty = true;
        sel.shown && key.is_some_and(|key| key.code == KeyCode::Esc || self.keys.action(key) == Some(Action::Interrupt))
    }

    /// The text behind the `[Copy]` tag at this screen cell, if there is one.
    fn copy_at(&self, column: u16, row: u16) -> Option<&str> {
        self.copy_hits.iter().find(|(r, start, end, _)| *r == row && (*start..*end).contains(&column)).map(|(.., text)| text.as_str())
    }

    fn prompt_at(&self, column: u16, row: u16) -> Option<&PromptHit> {
        self.prompt_hits.iter().find(|(r, start, end, _)| *r == row && (*start..*end).contains(&column)).map(|(.., hit)| hit)
    }

    /// A left click on a node's box in the /kubenodes window opens it.
    fn click_k8s(&mut self, column: u16, row: u16) {
        let hit = self.k8s_hits.iter().find(|(r, from, until, _)| *r == row && (*from..*until).contains(&column)).map(|(.., i)| *i);
        if let Some(i) = hit
            && let Overlay::K8s(view) = &mut self.overlay
        {
            // The cursor first goes to the box clicked; a second click opens it.
            view.click(i);
        }
    }

    fn scroll_by(&mut self, delta: i64) {
        if let Overlay::Text { scroll, lines, .. } = &mut self.overlay {
            // Not past the end, or it would take as much scrolling back before anything moved.
            let bottom = lines.len().saturating_sub(self.text_body);
            *scroll = ((*scroll).min(bottom) as i64 - delta).clamp(0, bottom as i64) as usize;
            if let (true, Some(view)) = (delta > 0, &mut self.live_view) {
                view.2 = false;
            }
        } else if let Overlay::Doctor { scroll, .. } = &mut self.overlay {
            *scroll = (*scroll as i64 - delta).max(0) as usize;
        } else if let Overlay::K8s(view) = &mut self.overlay {
            view.wheel(delta);
        } else {
            self.scroll = (self.scroll as i64 + delta).max(0) as usize;
        }
    }

    async fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        if let Some(approval) = self.approvals.front().cloned() {
            let decision = match key.code {
                KeyCode::Char('y') | KeyCode::Enter => Some("allow"),
                KeyCode::Char('a') => Some("always"),
                KeyCode::Char('n') | KeyCode::Esc => Some("deny"),
                KeyCode::Char('c') if ctrl => Some("deny"),
                _ => None,
            };
            if let Some(decision) = decision {
                self.approvals.pop_front();
                if let Err(e) = self.conn.call(Command::Approve { id: approval.id, decision: decision.into() }).await {
                    self.flash(format!("{e:#}"));
                }
            }
            return;
        }
        if !matches!(self.overlay, Overlay::None) {
            self.overlay_key(key).await;
            return;
        }
        let action = self.keys.action(&key);
        if self.files_focus && action != Some(Action::Files) {
            if self.files_key(key) {
                return;
            }
            // Anything else (typing, ctrl keys, the other panel's key) leaves it.
            self.files_focus = false;
        }
        if self.panel_focus && action == Some(Action::Panel) {
            // Its key again pops it back out.
            self.panel_focus = false;
            self.panel_hidden = true;
            self.dirty = true;
            return;
        }
        if self.panel_focus {
            if action == Some(Action::ClearObjective) {
                self.clear_objective();
                return;
            }
            if key.code == KeyCode::Enter {
                let row = self.nav().into_iter().filter(|n| n.anchor.is_some()).nth(self.panel_sel);
                if let Some(row) = row {
                    if let Some(id) = row.open {
                        self.open_agent(&id).await;
                        return;
                    }
                    if let Some(goal_id) = row.goal {
                        self.switch_goal(&goal_id).await;
                        return;
                    }
                    if row.restore {
                        self.restore_hidden();
                        return;
                    }
                }
            }
            if self.panel_key(key) {
                return;
            }
            // Anything else (typing, ctrl keys) goes back to the input.
            self.panel_focus = false;
        }

        if key.code != KeyCode::Tab && key.code != KeyCode::BackTab {
            // Any other key ends a run through the matching commands.
            self.completing = None;
        }
        let page = self.view_h.saturating_sub(2).max(1) as i64;
        // What [keys] binds comes first; everything after is typing and editing.
        match action {
            Some(Action::Interrupt) => {
                // With text in the box it clears that first, as ctrl+c does: a second press
                // is the one that interrupts.
                if !self.input.is_empty() {
                    self.input.clear();
                } else if self.stop_shells() {
                    // A command of the user's own is the first thing they would be stopping.
                } else if self.session.as_ref().is_some_and(|s| s.parent_id.is_some()) {
                    // Looking at a subagent: this goes back to whoever spawned it.
                    self.back().await;
                } else if self.run_state == "running" {
                    self.interrupt().await;
                }
                return;
            }
            // The super bar's key. A plain key, such as `, is that only in an empty input:
            // with something typed it is a character like any other.
            Some(Action::Super) if self.input.is_empty() || !plain_key(&key) => {
                self.open_quick();
                if let (true, KeyCode::Char(c)) = (plain_key(&key), key.code) {
                    self.quick_key = Some(c);
                }
                return;
            }
            // The slash held down. Its first repeat, coming after the keyboard's wait, looked
            // like a second tap: it put the bar away and was typed. This one, right behind
            // it, shows the key never came up: the slash is taken back and the bar is up
            // again, to stay up under the repeats that follow.
            Some(Action::Super) if key.code == KeyCode::Char('/') && self.slashes.repeating() && self.input.text == "/" => {
                self.input.clear();
                self.open_quick();
                self.quick_key = Some('/');
                return;
            }
            Some(Action::Panel) => {
                // Shift+tab walks back through the matches; else pop the objectives panel.
                if !(self.completing.is_some() && self.complete_command(true)) {
                    self.toggle_panel();
                }
                return;
            }
            Some(Action::Files) => {
                if !self.complete_command(false) {
                    self.toggle_files();
                }
                return;
            }
            Some(Action::ExpandTools) => return self.expanded = !self.expanded,
            Some(Action::Thinking) => return self.show_thinking = !self.show_thinking,
            Some(Action::Voice) => return self.toggle_voice(),
            // A copied picture never arrives as a terminal paste. This asks the
            // clipboard and waits, briefly: a Wayland clipboard with no owner does not answer.
            Some(Action::PasteImage) => return self.paste_image().await,
            Some(Action::ScrollUp) => return self.scroll_by(page),
            Some(Action::ScrollDown) => return self.scroll_by(-page),
            Some(Action::Quit) => {
                // With text in the box this is the usual "delete forward"; empty, it leaves.
                if self.input.is_empty() {
                    self.quit = true;
                } else {
                    self.input.delete();
                }
                return;
            }
            _ => {}
        }
        match key.code {
            KeyCode::Enter if alt || shift || ctrl => self.input.insert("\n"),
            KeyCode::Char('j') if ctrl => self.input.insert("\n"),
            KeyCode::Enter => self.submit().await,
            KeyCode::Char('c') if ctrl => {
                if !self.input.is_empty() {
                    self.input.clear();
                } else if self.stop_shells() {
                } else if self.run_state == "running" && self.last_ctrl_c.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
                    self.last_ctrl_c = Some(Instant::now());
                    self.interrupt().await;
                } else if self.last_ctrl_c.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                    self.quit = true;
                } else {
                    self.last_ctrl_c = Some(Instant::now());
                    self.flash("press ctrl+c again to quit; the daemon and any running work continue");
                }
            }
            KeyCode::Char('a') if ctrl => self.input.home(),
            KeyCode::Char('e') if ctrl => self.input.end(),
            KeyCode::Char('u') if ctrl => self.input.kill_to_start(),
            KeyCode::Char('k') if ctrl => self.input.kill_to_end(),
            KeyCode::Char('w') if ctrl => self.input.delete_word(),
            KeyCode::Up => self.input.up(),
            KeyCode::Down => self.input.down(),
            KeyCode::Left if ctrl || alt => self.input.word_left(),
            KeyCode::Right if ctrl || alt => self.input.word_right(),
            KeyCode::Left => self.input.left(),
            // At the end of the line, right takes the suggestion, as in a shell.
            KeyCode::Right if self.ghost().is_some() => {
                self.complete_command(false);
            }
            KeyCode::Right => self.input.right(),
            KeyCode::Home => self.input.home(),
            KeyCode::End => self.input.end(),
            KeyCode::Backspace if ctrl || alt => self.input.delete_word(),
            KeyCode::Backspace => self.input.backspace(),
            KeyCode::Delete => self.input.delete(),
            // Shift+tab walks back through the matching commands, or pops the goal and work panel.
            KeyCode::BackTab => {
                if !self.complete_command(true) {
                    self.toggle_panel();
                }
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                let mut buf = [0u8; 4];
                self.input.insert(c.encode_utf8(&mut buf));
            }
            _ => {}
        }
    }

    async fn overlay_key(&mut self, key: KeyEvent) {
        let code = key.code;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Only the very next key can be the second g of gg.
        let after_g = std::mem::take(&mut self.text_gg);
        if let Overlay::Config(view) = &mut self.overlay {
            // Letters are text while a setting is typed, so this window has its own keys.
            match view.key(key) {
                settings::Act::Nothing => {}
                settings::Act::Close => self.overlay = Overlay::None,
                settings::Act::Save(changes) => self.keep_config(changes).await,
            }
            self.dirty = true;
            return;
        }
        if let Overlay::Vault(view) = &mut self.overlay {
            // Letters are text while a setting is typed, so this window has its own keys.
            match view.key(key) {
                vault::Act::Nothing => {}
                vault::Act::Close => self.overlay = Overlay::None,
                vault::Act::Look => self.look_at_vault(true),
                vault::Act::Keep(cfg) => self.keep_vault(cfg).await,
            }
            self.dirty = true;
            return;
        }
        if let Overlay::Pack(view) = &mut self.overlay {
            // Letters are the filter while it is typed, so this window has its own keys.
            let act = view.key(key);
            self.pack_act(act);
            self.dirty = true;
            return;
        }
        if let Overlay::Packs(view) = &mut self.overlay {
            // Letters are text while a pack is typed, and y and n answer what a job asks.
            match view.key(key) {
                packs::Act::Nothing => {}
                packs::Act::Close => self.overlay = Overlay::None,
                packs::Act::Run(job) => {
                    let (run, answers) = view.start(&job);
                    let (tx, paths) = (self.bg_tx.clone(), self.paths.clone());
                    // git and a pack's build wait on the network and the disk: off the screen's thread.
                    tokio::task::spawn_blocking(move || {
                        let ui = packs::Chan::new(
                            move |said| {
                                let _ = tx.send(Bg::Packs(run, said));
                            },
                            answers,
                        );
                        let result = tokio::runtime::Handle::current().block_on(packs::run(&paths, job, &ui));
                        ui.done(result);
                    });
                }
            }
            self.dirty = true;
            return;
        }
        if let Overlay::Ssh(view) = &mut self.overlay {
            // Letters are text while a host is typed, so this window has its own keys.
            let act = view.key(key);
            let busy = self.run_state == "running";
            match act {
                ssh::Act::Nothing => {}
                ssh::Act::Close => self.overlay = Overlay::None,
                ssh::Act::Go(_) | ssh::Act::Home if busy => {
                    if let Overlay::Ssh(view) = &mut self.overlay {
                        view.said = "the session is working: move it to another machine between turns".to_string();
                    }
                }
                ssh::Act::Go(host) => self.reach_host(&host, "", true),
                ssh::Act::Home => self.come_home().await,
                ssh::Act::Test(host) => self.reach_host(&host, "", false),
                ssh::Act::Save { name, host } => {
                    let done = format!("{name} is kept in config.toml: enter works there, t tests it");
                    self.ask_ssh(Command::SshSave { name, host }, SshAsked::Hosts(Some(done)));
                }
                ssh::Act::Remove(name) => {
                    let done = format!("{name} is taken out of config.toml");
                    self.ask_ssh(Command::SshRemove { name }, SshAsked::Hosts(Some(done)));
                }
            }
            self.dirty = true;
            return;
        }
        if let Overlay::Mcp(view) = &mut self.overlay {
            // Letters are text while a server is typed, so this window has its own keys.
            match view.key(key) {
                mcp::Act::Nothing => {}
                mcp::Act::Close => self.overlay = Overlay::None,
                mcp::Act::Open(url) => crate::mcp::oauth::open_browser(&url),
                mcp::Act::Do { name, action } => {
                    let done = match action {
                        "enable" => format!("{name} is on: its tools are offered to sessions once it is reached"),
                        "disable" => format!("{name} is off: its tools are no longer offered"),
                        "refresh" => format!("reaching {name} again…"),
                        "login" => format!("signing in to {name}…"),
                        "logout" => format!("signed out of {name}"),
                        "remove" => format!("{name} is removed"),
                        _ => String::new(),
                    };
                    self.ask_mcp(Command::McpAction { name, action: action.to_string() }, Some(done));
                }
                mcp::Act::Add { name, server } => {
                    let done = format!("{name} is added{}", if crate::mcp::uses_oauth(&server) { "; l signs in if it asks" } else { "" });
                    self.ask_mcp(Command::McpAdd { name, server }, Some(done));
                }
            }
            self.dirty = true;
            return;
        }
        if let Overlay::K8s(view) = &mut self.overlay {
            // The window scrolls its own lines, so it has its own keys.
            let room = view.room;
            match view.key(key, room) {
                k8sview::Act::Nothing => {}
                k8sview::Act::Close => self.close_k8s(),
                k8sview::Act::Refresh => self.read_k8s(),
                k8sview::Act::Logs => self.read_k8s_logs(),
                k8sview::Act::Copy(text) => match clipboard::write_clipboard(&text) {
                    Ok(()) => self.flash(format!("copied: {text}")),
                    Err(e) => self.flash(format!("copy failed: {e}")),
                },
            }
            self.dirty = true;
            return;
        }
        if let Overlay::Models(p) = &mut self.overlay {
            // Letters go to the filter here, so this list has its own keys.
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let page = self.view_h.saturating_sub(4).max(1) as i64;
            let mut chosen: Option<(Target, String)> = None;
            let mut close = false;
            match code {
                KeyCode::Esc if p.filter.is_empty() => close = true,
                KeyCode::Esc => {
                    p.filter.clear();
                    p.seek_current();
                }
                KeyCode::Char('c') if ctrl => close = true,
                KeyCode::Up => p.move_by(-1),
                KeyCode::Down => p.move_by(1),
                KeyCode::PageUp => p.move_by(-page),
                KeyCode::PageDown => p.move_by(page),
                KeyCode::Tab => p.cycle_target(true),
                KeyCode::BackTab => p.cycle_target(false),
                KeyCode::Backspace => p.erase(),
                KeyCode::Enter => chosen = p.selected().map(|m| (p.target, m)),
                KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => p.type_char(c),
                _ => {}
            }
            if let Some((target, model)) = chosen {
                self.overlay = Overlay::None;
                self.apply_model(target, model).await;
            } else if close {
                self.overlay = Overlay::None;
            }
            return;
        }
        if let Overlay::Themes { sel, before } = &mut self.overlay {
            // Moving over a theme puts it in force, so the whole screen shows what it would be.
            let names = theme::names();
            let last = names.len() - 1;
            match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(last),
                KeyCode::Home => *sel = 0,
                KeyCode::End => *sel = last,
                KeyCode::Enter => {
                    let chosen = names[*sel].to_string();
                    self.overlay = Overlay::None;
                    self.keep_theme(&chosen);
                    return;
                }
                KeyCode::Esc | KeyCode::Char('q') => {
                    theme::set(before);
                    self.overlay = Overlay::None;
                    return;
                }
                _ => return,
            }
            theme::set(names[*sel]);
            return;
        }
        if let Overlay::Doctor { scroll, .. } = &mut self.overlay {
            match code {
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *scroll += 1,
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::PageDown | KeyCode::Char(' ') => *scroll += 10,
                KeyCode::Home => *scroll = 0,
                KeyCode::Char('r') => self.open_doctor(),
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => self.overlay = Overlay::None,
                _ => {}
            }
            return;
        }
        if let Overlay::Kube { rows, sel } = &mut self.overlay {
            let last = rows.len().saturating_sub(1);
            match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(last),
                KeyCode::Home => *sel = 0,
                KeyCode::End => *sel = last,
                KeyCode::Enter => {
                    let chosen = rows.get(*sel).map(|r| r.label.clone());
                    self.overlay = Overlay::None;
                    if let Some(chosen) = chosen {
                        self.keep_kube(&chosen);
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = Overlay::None,
                _ => {}
            }
            return;
        }
        if let Overlay::Help(view) = &mut self.overlay {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            let mut close = false;
            if view.typing {
                match code {
                    KeyCode::Enter => view.typing = false,
                    KeyCode::Esc => {
                        view.typing = false;
                        if view.find.is_empty() {
                            close = true;
                        } else {
                            view.find.clear();
                        }
                    }
                    KeyCode::Backspace => {
                        view.find.pop();
                    }
                    KeyCode::Char(c) if !ctrl && !alt => view.find.push(c),
                    KeyCode::Char('c') if ctrl => close = true,
                    _ => {}
                }
                view.scroll = 0;
            } else {
                let page = self.view_h.saturating_sub(4).max(1);
                match code {
                    KeyCode::Char('/') => view.typing = true,
                    KeyCode::Up | KeyCode::Char('k') => view.scroll = view.scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => view.scroll = view.scroll.saturating_add(1),
                    KeyCode::PageUp => view.scroll = view.scroll.saturating_sub(page),
                    KeyCode::PageDown | KeyCode::Char(' ') => view.scroll = view.scroll.saturating_add(page),
                    KeyCode::Esc | KeyCode::Char('q') => close = true,
                    KeyCode::Char('c') if ctrl => close = true,
                    _ => {}
                }
            }
            if close {
                self.overlay = Overlay::None;
            }
            self.dirty = true;
            return;
        }
        let ctrl_c = code == KeyCode::Char('c') && ctrl;
        // The log's own keys are plain letters: ctrl+f is a page down there as anywhere.
        if self.showing_logs() && !ctrl && self.log_key(code) {
            return;
        }
        let close = matches!(code, KeyCode::Esc | KeyCode::Char('q')) || ctrl_c;
        if close {
            self.overlay = Overlay::None;
            self.logs = None;
            self.file_view = None;
            self.trace = None;
            return;
        }
        if matches!(self.overlay, Overlay::Trace) {
            // Enter on a step goes to it in the conversation: this one's, or a subagent's.
            if let Some((session, message)) = self.trace_key(code) {
                self.overlay = Overlay::None;
                self.trace = None;
                if self.sid().as_deref() != Some(session.as_str()) {
                    self.open_agent(&session).await;
                }
                self.jump = Some(message);
            }
            self.dirty = true;
            return;
        }
        // From a file's history, enter goes to where it was last touched in the conversation.
        if code == KeyCode::Enter && matches!(self.overlay, Overlay::Text { .. }) {
            if let Some(anchor) = self.file_view.take().and_then(|v| v.anchor) {
                self.overlay = Overlay::None;
                self.files_focus = false;
                self.jump = Some(anchor);
                return;
            }
        }
        // A command a window shows to be run is copied whole by its key: c, or its number among several.
        if let Overlay::Text { lines, .. } = &self.overlay {
            let commands: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix(COMMAND_ROW)).collect();
            let which = match code {
                KeyCode::Char('c') if !ctrl && commands.len() == 1 => Some(0),
                KeyCode::Char(n @ '1'..='9') if !ctrl && commands.len() > 1 => Some(n as usize - '1' as usize),
                _ => None,
            };
            if let Some(command) = which.and_then(|i| commands.get(i)).map(|c| c.to_string()) {
                match clipboard::write_clipboard(&command) {
                    Ok(()) => self.flash(format!("copied: {command}")),
                    Err(e) => self.flash(format!("copy failed: {e}")),
                }
                return;
            }
        }
        let page = self.view_h.saturating_sub(4).max(1);
        let mut open: Option<String> = None;
        let mut goal_action: Option<(String, &'static str)> = None;
        let mut new_goal = false;
        let agent_ids: Vec<String> = self.my_agents().iter().map(|a| a.id.clone()).collect();
        let mut open_agent: Option<String> = None;
        let mut open_provider: Option<String> = None;
        match &mut self.overlay {
            Overlay::Agents { sel } => match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(agent_ids.len().saturating_sub(1)),
                KeyCode::Enter => open_agent = agent_ids.get(*sel).cloned(),
                _ => {}
            },
            Overlay::Providers { data, sel } => match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(data.all.len().saturating_sub(1)),
                KeyCode::Enter => open_provider = data.all.get(*sel).map(|p| p.name.clone()),
                _ => {}
            },
            Overlay::Models(_) | Overlay::Vault(_) | Overlay::Mcp(_) | Overlay::Ssh(_) | Overlay::Config(_) | Overlay::Pack(_) | Overlay::Packs(_) => {}
            Overlay::Sessions { list, sel } => match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(list.len().saturating_sub(1)),
                KeyCode::PageUp => *sel = sel.saturating_sub(page),
                KeyCode::PageDown => *sel = (*sel + page).min(list.len().saturating_sub(1)),
                KeyCode::Enter => open = list.get(*sel).map(|s| s.id.clone()),
                _ => {}
            },
            Overlay::Goals { list, sel } => match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(list.len().saturating_sub(1)),
                KeyCode::Enter => open = list.get(*sel).and_then(|g| g.session_id.clone()),
                KeyCode::Char('p') => {
                    if let Some(g) = list.get(*sel) {
                        goal_action = Some((g.id.clone(), if g.status == "active" { "pause" } else { "resume" }));
                    }
                }
                KeyCode::Char('x') => goal_action = list.get(*sel).map(|g| (g.id.clone(), "cancel")),
                KeyCode::Char('n') => new_goal = true,
                _ => {}
            },
            Overlay::Text { scroll, lines, .. } => {
                // vim: gg the top, G the bottom, ctrl+d/u half pages, ctrl+f/b full pages.
                let g = code == KeyCode::Char('g') && !ctrl;
                let gg = g && after_g;
                self.text_gg = g && !gg;
                let half = (page / 2).max(1);
                let bottom = lines.len().saturating_sub(self.text_body);
                let goes = gg
                    || matches!(code, KeyCode::Up | KeyCode::Char('k') | KeyCode::PageUp | KeyCode::Char('G'))
                    || ctrl && matches!(code, KeyCode::Char('d' | 'u' | 'f' | 'b'));
                if let (true, Some(view)) = (goes, &mut self.live_view) {
                    // Stop following the end before moving by hand.
                    view.2 = false;
                }
                // From where the view actually is: one that follows its end is set past it.
                let at = (*scroll).min(bottom);
                *scroll = match code {
                    _ if gg => 0,
                    KeyCode::Char('G') => bottom,
                    KeyCode::Char('d') if ctrl => at + half,
                    KeyCode::Char('u') if ctrl => at.saturating_sub(half),
                    KeyCode::Char('f') if ctrl => at + page,
                    KeyCode::Char('b') if ctrl => at.saturating_sub(page),
                    KeyCode::Up | KeyCode::Char('k') => at.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => at + 1,
                    KeyCode::PageUp => at.saturating_sub(page),
                    KeyCode::PageDown | KeyCode::Char(' ') => at + page,
                    _ => at,
                }
                .min(bottom);
                if code == KeyCode::Enter {
                    self.overlay = Overlay::None;
                }
            }
            Overlay::Budget { goal, sel } => match code {
                KeyCode::Up | KeyCode::Char('k') => *sel = sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1).min(BUDGETS.len() - 1),
                KeyCode::Enter => goal_action = Some((goal.clone(), BUDGETS[*sel].1)),
                _ => {}
            },
            // The themes, the trace and the help have their keys taken above.
            Overlay::None | Overlay::Themes { .. } | Overlay::Trace | Overlay::Help(_) | Overlay::K8s(_) | Overlay::Kube { .. } | Overlay::Doctor { .. } => {}
        }
        if let Some(id) = open {
            self.back_to = None;
            if let Err(e) = self.attach(&id).await {
                self.overlay = Overlay::None;
                self.error(format!("{e:#}"));
            }
        }
        if let Some(id) = open_agent {
            self.overlay = Overlay::None;
            self.open_agent(&id).await;
        }
        if let Some(name) = open_provider {
            // The lists are already here: narrow the same data to this provider.
            if let Overlay::Providers { mut data, .. } = std::mem::replace(&mut self.overlay, Overlay::None) {
                data.only = Some(name);
                data.seek_current();
                self.overlay = Overlay::Models(data);
            }
        }
        if new_goal {
            // A new one, from the list of them: the command waits in the input for what to achieve.
            self.overlay = Overlay::None;
            self.input.set("/goal ".to_string());
        }
        if let Some((id, action)) = goal_action {
            match self.conn.call(Command::GoalAction { id, action: action.into() }).await {
                Ok(said) if matches!(self.overlay, Overlay::Budget { .. }) => {
                    self.overlay = Overlay::None;
                    let goal: Option<Goal> = serde_json::from_value(said["goal"].clone()).ok();
                    self.flash(match goal.map(|g| g.allowance(now())).filter(|a| !a.is_empty()) {
                        Some(allowed) if action != "pause" => format!("the goal may work: {allowed}"),
                        _ => "the goal is paused".to_string(),
                    });
                }
                Ok(_) => self.open_goals(),
                Err(e) => self.flash(format!("{e:#}")),
            }
        }
    }

    // ---- side panel ---------------------------------------------------------

    fn agent_row(&self, a: &AgentInfo, indent: usize) -> Nav {
        let (mark, mark_style) = agent_mark(&a.state, self.spin);
        let status = match a.state.as_str() {
            "running" => agent_status(a),
            "done" => format!("done in {}", fmt_duration(a.elapsed(now()))),
            other => other.to_string(),
        };
        let mut detail = format!("task: {}", first_line(&a.task, 400));
        if !a.active() && !a.summary.is_empty() {
            detail.push_str(&format!("\nresult: {}", a.summary));
        }
        Nav {
            text: format!("{} · {status}", a.name),
            detail,
            mark,
            mark_style,
            style: if a.state == "running" { Style::new() } else { Style::new().fg(Color::DarkGray) },
            anchor: Some(self.spawn_anchor(&a.spawn_call)),
            indent,
            rank: if a.state == "running" { 1 } else { 0 },
            open: Some(a.id.clone()),
            goal: None,
            restore: false,
        }
    }

    /// Take the project's work items in, with where this session touched each
    /// and which session last touched each.
    fn set_work(&mut self, items: Vec<WorkItem>) {
        self.work = Overview { items };
        self.work_anchors = match self.sid() {
            Some(sid) => crate::work::anchors(&self.store, &sid).unwrap_or_default(),
            None => Default::default(),
        };
        self.work_owners = crate::work::last_sessions(&self.store, &self.project()).unwrap_or_default();
        self.work_hidden = crate::work::hidden_ids(&crate::work::root(&self.cfg, &self.paths), &self.project());
        self.refresh_goals();
    }

    /// The goals of the project on screen, for naming the trees work is grouped into.
    fn refresh_goals(&mut self) {
        let project = self.project();
        self.goals = self
            .store
            .goal_list(true)
            .unwrap_or_default()
            .into_iter()
            .filter(|g| context::project_dir(&g.cwd) == project)
            .collect();
    }

    /// What a work tree is headed by: the objective of the goal it belongs to,
    /// or its own title when it has none.
    fn objective_label(&self, item: &WorkItem) -> String {
        self.goals
            .iter()
            .find(|g| g.id == item.goal)
            .map(|g| g.objective.trim().to_string())
            .unwrap_or_else(|| item.title.clone())
    }

    /// The objectives the panel cycles through: each top-level work tree, in the
    /// order it is shown, with the goal it serves when it has one.
    fn objectives(&self) -> Vec<Objective> {
        let mine = |i: &WorkItem| self.work_anchors.contains_key(&i.id) || self.work.descendants(&i.id).iter().any(|d| self.work_anchors.contains_key(&d.id));
        self.work
            .items
            .iter()
            .filter(|i| i.parent.is_none() && (!i.closed() || mine(i)) && !self.work_cleared.contains(&i.id))
            .filter(|i| !self.work_hidden.iter().any(|h| h.id == i.id || (!h.goal.is_empty() && h.goal == i.goal)))
            .map(|i| Objective {
                id: i.id.clone(),
                label: self.objective_label(i),
                goal: (!i.goal.is_empty()).then(|| i.goal.clone()),
            })
            .collect()
    }

    /// How a tree's leaves stand: (done, live).
    fn tree_progress(&self, id: &str) -> (usize, usize) {
        let Some(root) = self.work.get(id) else { return (0, 0) };
        let mut all = self.work.descendants(id);
        all.push(root);
        let leaves: Vec<&WorkItem> = all.into_iter().filter(|i| self.work.children(&i.id).is_empty() && i.status != "dropped").collect();
        (leaves.iter().filter(|i| i.status == "done").count(), leaves.len())
    }

    /// The WORK section rows and, for each objective in order, the [start, end) of
    /// its selectable rows *within this section*. The focused objective is expanded
    /// to its full tree; the others collapse to a one-line summary.
    fn work_section(&self, agents: &[&AgentInfo]) -> (Vec<Nav>, Vec<(usize, usize)>) {
        let heading_style = Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        let heading = |text: String| Nav {
            text,
            detail: String::new(),
            mark: "",
            mark_style: heading_style,
            style: heading_style,
            anchor: None,
            indent: 0,
            rank: 0,
            open: None,
            goal: None,
            restore: false,
        };
        let mut rows = Vec::new();
        let mut spans = Vec::new();
        let objectives = self.objectives();
        if objectives.is_empty() {
            if let Some(r) = self.hidden_row() {
                rows.push(r);
            }
            return (rows, spans);
        }
        let (done, live) = objectives.iter().fold((0, 0), |(d, l), o| {
            let (od, ol) = self.tree_progress(&o.id);
            (d + od, l + ol)
        });
        rows.push(heading(format!("WORK · {done}/{live} done")));
        let anchors = |rows: &[Nav]| rows.iter().filter(|r| r.anchor.is_some()).count();
        let focused = self.panel_objective.min(objectives.len() - 1);
        for (i, obj) in objectives.iter().enumerate() {
            if i == focused {
                rows.push(heading(format!("◆ {}", obj.label)));
                let start = anchors(&rows);
                let root_at = rows.len();
                if let Some(root) = self.work.get(&obj.id) {
                    self.work_rows(root, 0, agents, &mut rows);
                }
                // Enter on the root row of a goal switches to that goal.
                if let (Some(g), Some(root_row)) = (&obj.goal, rows.get_mut(root_at)) {
                    root_row.goal = Some(g.clone());
                }
                spans.push((start, anchors(&rows)));
            } else {
                let (d, l) = self.tree_progress(&obj.id);
                let start = anchors(&rows);
                let anchor = self.work_anchors.get(&obj.id).copied().unwrap_or(i64::MAX);
                let mut summary = Nav {
                    text: format!("▸ {} · {}/{}", obj.label, d, l),
                    detail: String::new(),
                    mark: "▸",
                    mark_style: dim,
                    style: dim,
                    anchor: Some(anchor),
                    indent: 0,
                    rank: 0,
                    open: None,
                    goal: obj.goal.clone(),
                    restore: false,
                };
                if let Some(owner) = self
                    .work_owners
                    .get(&obj.id)
                    .filter(|o| Some(o.as_str()) != self.sid().as_deref())
                    .filter(|_| !self.work_anchors.contains_key(&obj.id))
                {
                    summary.detail = format!("from another session: narsil resume {owner}");
                }
                rows.push(summary);
                spans.push((start, start + 1));
            }
        }
        if let Some(r) = self.hidden_row() {
            rows.push(r);
            // It sits below the last tree: up/down from that tree can reach it.
            if let Some(last_span) = spans.last_mut() {
                last_span.1 += 1;
            }
        }
        (rows, spans)
    }

    /// The `+N hidden` row at the foot of the work trees, when anything is hidden.
    fn hidden_row(&self) -> Option<Nav> {
        let n = self.work_hidden.len();
        (n > 0).then(|| Nav {
            text: format!("+{n} hidden · enter restores"),
            detail: String::new(),
            mark: "↺",
            mark_style: Style::new().fg(Color::DarkGray),
            style: Style::new().fg(Color::DarkGray),
            anchor: Some(i64::MAX),
            indent: 0,
            rank: 0,
            open: None,
            goal: None,
            restore: true,
        })
    }

    /// The [start, end) of each objective's selectable rows across the whole panel.
    fn objective_spans(&self) -> Vec<(usize, usize)> {
        self.nav_full().1
    }

    /// Switch this session to the goal named, opening the session it works in.
    async fn switch_goal(&mut self, goal_id: &str) {
        let session = self.goals.iter().find(|g| g.id == goal_id).and_then(|g| g.session_id.clone());
        match session {
            Some(sid) => {
                if let Err(e) = self.attach(&sid).await {
                    self.error(format!("{e:#}"));
                }
            }
            None => self.flash("this goal has not started; it will pick up when it does"),
        }
    }

    /// Hide the focused objective from the panel, without dropping any work. It
    /// stays hidden until the `+N hidden` row restores it, even after a restart.
    fn clear_objective(&mut self) {
        let (id, goal) = {
            let objectives = self.objectives();
            if objectives.is_empty() {
                self.flash("nothing to clear");
                return;
            }
            let focused = self.panel_objective.min(objectives.len() - 1);
            let obj = &objectives[focused];
            (obj.id.clone(), obj.goal.clone())
        };
        self.work_hidden.push(crate::work::HiddenObjective { id, goal: goal.unwrap_or_default() });
        self.save_hidden();
        // Focus the next objective along, and keep the selection on a real row.
        let n = self.objectives().len();
        self.panel_objective = if n == 0 { 0 } else { self.panel_objective.min(n - 1) };
        if let Some((start, _)) = self.objective_spans().get(self.panel_objective) {
            self.panel_sel = *start;
        } else {
            self.panel_sel = 0;
        }
        self.flash("hidden from the panel; the +N hidden row at the bottom restores it");
    }

    /// Put back everything hidden from the panel.
    fn restore_hidden(&mut self) {
        if self.work_hidden.is_empty() {
            return;
        }
        self.work_hidden.clear();
        self.save_hidden();
        self.panel_objective = 0;
        if let Some((start, _)) = self.objective_spans().first() {
            self.panel_sel = *start;
        } else {
            self.panel_sel = 0;
        }
        self.flash("restored");
    }

    /// Persist the hidden set beside the project's work notes.
    fn save_hidden(&mut self) {
        let root = crate::work::root(&self.cfg, &self.paths);
        if let Err(e) = crate::work::save_hidden(&root, &self.project(), &self.work_hidden) {
            self.flash(format!("could not save hidden work: {e:#}"));
        }
    }

    /// The project the screen is about: the open session's, or this directory's.
    fn project(&self) -> String {
        context::project_dir(self.session.as_ref().map(|s| s.cwd.as_str()).unwrap_or(&self.cwd))
    }

    /// One work item as a panel row, then its subagents and its parts.
    fn work_rows(&self, item: &WorkItem, depth: usize, agents: &[&AgentInfo], rows: &mut Vec<Nav>) {
        let dim = Style::new().fg(Color::DarkGray);
        let parts = self.work.children(&item.id);
        let blockers = self.work.open_blockers(item);
        let mine: Vec<&AgentInfo> = agents.iter().copied().filter(|a| a.objective == item.title).collect();
        // Someone is on it right now: a running subagent, or this session itself.
        let active = mine.iter().any(|a| a.state == "running")
            || (item.status == "in_progress" && self.run_state == "running" && self.sid().as_deref() == Some(item.claimed_by.as_str()));
        let (mark, style): (&'static str, Style) = match item.status.as_str() {
            "done" => ("✓", Style::new().fg(Color::Green)),
            "dropped" => ("✗", dim.add_modifier(Modifier::CROSSED_OUT)),
            "waiting" => ("?", Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
            "in_progress" => ("▶", Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            _ if !parts.is_empty() => ("▾", Style::new().add_modifier(Modifier::BOLD)),
            _ if !blockers.is_empty() => ("·", dim),
            _ => ("○", Style::new()),
        };
        let mut text = item.title.clone();
        if !parts.is_empty() {
            let live: Vec<&WorkItem> = self.work.descendants(&item.id).into_iter().filter(|p| p.status != "dropped" && self.work.children(&p.id).is_empty()).collect();
            text.push_str(&format!(" · {}/{}", live.iter().filter(|p| p.status == "done").count(), live.len()));
        }
        let mut detail: Vec<String> = Vec::new();
        if !blockers.is_empty() && !item.closed() {
            detail.push(format!("after: {}", blockers.iter().map(|b| b.title.as_str()).collect::<Vec<_>>().join(", ")));
        }
        if item.status == "in_progress" && !item.claimed_by.is_empty() {
            detail.push(if item.claimed_agent.is_empty() { format!("held by session {}", item.claimed_by) } else { format!("held by subagent {}", item.claimed_agent) });
        }
        if !item.body.trim().is_empty() {
            detail.push(first_line(&item.body, 300));
        }
        if !item.result.trim().is_empty() {
            detail.push(format!("result: {}", first_line(&item.result, 300)));
        }
        // Not touched in this conversation, so there is nowhere here to jump to: say where its history is.
        let here = self.work_anchors.get(&item.id).copied();
        if here.is_none() {
            if let Some(owner) = self.work_owners.get(&item.id).filter(|o| Some(o.as_str()) != self.sid().as_deref()) {
                detail.push(format!("from another session: narsil resume {owner}"));
            }
        }
        // Done is ticked in green and struck through, as on a list being worked down.
        let text_style = if item.status == "done" { dim.add_modifier(Modifier::CROSSED_OUT) } else { style };
        let mut nav = Nav {
            text,
            detail: detail.join("\n"),
            mark,
            mark_style: style,
            style: text_style,
            // i64::MAX is past every message: selecting such a row moves nothing.
            anchor: Some(here.unwrap_or(i64::MAX)),
            indent: depth * 2,
            rank: match (item.status.as_str(), active) {
                ("in_progress", true) => 3,
                ("in_progress", false) => 2,
                _ => 0,
            },
            open: None,
            goal: None,
            restore: false,
        };
        if active {
            nav.mark = SPINNER[self.spin % SPINNER.len()];
            nav.mark_style = Style::new().fg(Color::Yellow);
        }
        rows.push(nav);
        rows.extend(mine.into_iter().map(|a| self.agent_row(a, depth * 2 + 2)));
        for part in parts {
            self.work_rows(part, depth + 1, agents, rows);
        }
    }

    /// The rows of the side panel: the goal, the work graph with the subagents
    /// holding each item beneath it, subagents that hold no item, and recorded
    /// milestones.
    /// What was last asked of this session, once narsil has started doing something about
    /// it: the text, the message it was, and how it stands ("working", "done", "interrupted").
    /// A goal has its own place in the panel, and a question that was simply answered is not
    /// an objective.
    fn objective(&self) -> Option<(String, i64, &'static str)> {
        let session = self.session.as_ref()?;
        if self.goal.is_some() || session.parent_id.is_some() {
            return None;
        }
        // The last thing asked that narsil acted on. A question asked since, and simply
        // answered, sets no new objective and leaves this one standing.
        let mut later = self.entries.len();
        let mut found = None;
        for at in (0..self.entries.len()).rev() {
            if !matches!(self.entries[at].item, Item::User { .. }) {
                continue;
            }
            if self.entries[at + 1..later].iter().any(|e| matches!(e.item, Item::Tool { .. })) {
                found = Some((at, later == self.entries.len() || !self.entries[later..].iter().any(|e| matches!(e.item, Item::Tool { .. }))));
                break;
            }
            later = at;
        }
        let (at, _) = found?;
        let Item::User { text } = &self.entries[at].item else { return None };
        let asked = text.lines().map(str::trim).find(|l| !l.is_empty())?;
        let msg = self.entries[at].msg_id;
        if self.objective_cleared == Some(msg) {
            return None;
        }
        // It is the one being worked on only if nothing has been asked after it.
        let latest = !self.entries[at + 1..].iter().any(|e| matches!(e.item, Item::User { .. }));
        let state = match (self.run_state.as_str(), latest) {
            ("running", true) => "working",
            ("interrupted", true) => "interrupted",
            _ => "done",
        };
        Some((asked.to_string(), msg, state))
    }

    fn nav(&self) -> Vec<Nav> {
        self.nav_full().0
    }

    /// The panel rows, and for each objective the [start, end) of its selectable
    /// rows among all the rows — so left/right and up/down can keep their place.
    fn nav_full(&self) -> (Vec<Nav>, Vec<(usize, usize)>) {
        let heading_style = Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        let heading = |text: String| Nav {
            text,
            detail: String::new(),
            mark: "",
            mark_style: heading_style,
            style: heading_style,
            anchor: None,
            indent: 0,
            rank: 0,
            open: None,
            goal: None,
            restore: false,
        };
        let row = |text: String, mark: &'static str, style: Style, anchor: i64| Nav {
            text,
            detail: String::new(),
            mark,
            mark_style: style,
            style,
            anchor: Some(anchor),
            indent: 0,
            rank: 0,
            open: None,
            goal: None,
            restore: false,
        };
        let agents = self.my_agents();
        let mut rows = Vec::new();
        if let Some(g) = &self.goal {
            rows.push(heading(format!("GOAL · {} · turn {}{}", g.status, g.iterations, if g.open_ended() { " · open-ended" } else { "" })));
            // Struck through once it is achieved.
            let (mark, style) = if g.status == "completed" { ("✓", dim.add_modifier(Modifier::CROSSED_OUT)) } else { ("◆", Style::new()) };
            let mut goal = row(g.objective.trim().to_string(), mark, style, 0);
            if g.status == "completed" {
                goal.mark_style = Style::new().fg(Color::Green);
            }
            rows.push(goal);
            // Where it ends, as the agent set it out: or that it does not, and so goes on until stopped.
            if g.open_ended() && g.status != "completed" {
                let hours = self.cfg.goals.open_ended_hours;
                let text = match g.allowance(now()) {
                    given if !given.is_empty() => format!("no finish line: {given} (/budget to change)"),
                    _ if hours > 0.0 => format!("no finish line: it works until you stop it, or pauses after {hours} h (/budget)"),
                    _ => "no finish line: it works until you stop it (/budget)".to_string(),
                };
                let mut open = row(text, "∞", Style::new().fg(Color::Yellow), 0);
                open.mark_style = Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD);
                rows.push(open);
            } else if !g.done_when.is_empty() && !g.open_ended() {
                rows.push(row("done when:".to_string(), " ", dim, 0));
                for check in g.done_when.lines() {
                    rows.push(row(check.to_string(), if g.status == "completed" { "✓" } else { "□" }, dim, 0));
                }
            }
        }
        // What was asked for in passing is the objective until the next thing is asked: shown while
        // it is worked on, struck through when it is done. A plan laid out under it says the same
        // with its steps, so then the plan stands for it.
        if let Some((asked, msg, state)) = self.objective() {
            let planned = self.work.items.iter().any(|i| i.parent.is_none() && i.title == first_line(&asked, 70) && !self.work_cleared.contains(&i.id));
            if !planned {
                rows.push(heading(format!("OBJECTIVE · {state}")));
                let (mark, mark_style, style) = match state {
                    "done" => ("✓", Style::new().fg(Color::Green), dim.add_modifier(Modifier::CROSSED_OUT)),
                    "working" => ("▶", Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD), Style::new().add_modifier(Modifier::BOLD)),
                    _ => ("⏸", Style::new().fg(Color::Magenta), Style::new()),
                };
                let mut objective = row(asked, mark, style, msg);
                objective.mark_style = mark_style;
                objective.rank = if state == "working" { 2 } else { 0 };
                rows.push(objective);
            }
        }
        // The work graph, one tree per objective: what is unfinished in this directory,
        // and what this session itself worked on. Work finished in earlier sessions belongs
        // to their history, which `narsil resume` opens; it is not shown here, where there
        // would be nothing in the conversation to go to. The focused objective is expanded;
        // the others collapse to a one-line summary. `base` is where its selectable rows
        // begin, so the spans returned line up with the whole panel.
        let base = rows.iter().filter(|r| r.anchor.is_some()).count();
        let (work_rows, local) = self.work_section(&agents);
        let spans: Vec<(usize, usize)> = local.into_iter().map(|(s, e)| (base + s, base + e)).collect();
        rows.extend(work_rows);
        let loose: Vec<&AgentInfo> =
            agents.iter().copied().filter(|a| !self.work.items.iter().any(|i| i.title == a.objective)).collect();
        if !loose.is_empty() {
            // Everything still in flight, and the most recent few that are not.
            const RECENT: usize = 6;
            let finished = loose.iter().filter(|a| !a.active()).count();
            let hidden = finished.saturating_sub(RECENT);
            let running = loose.iter().filter(|a| a.state == "running").count();
            let mut title = "AGENTS".to_string();
            if running > 0 {
                title.push_str(&format!(" · {running} running"));
            }
            if hidden > 0 {
                title.push_str(&format!(" · +{hidden} earlier (/agents)"));
            }
            rows.push(heading(title));
            let mut skipped = 0;
            for a in loose {
                if !a.active() && skipped < hidden {
                    skipped += 1;
                    continue;
                }
                rows.push(self.agent_row(a, 0));
            }
        }
        if !self.milestones.is_empty() {
            rows.push(heading("MILESTONES".into()));
            for (text, anchor, _) in &self.milestones {
                rows.push(row(text.clone(), "•", dim, *anchor));
            }
        }
        (rows, spans)
    }

    fn nav_anchors(&self) -> Vec<i64> {
        self.nav().into_iter().filter_map(|n| n.anchor).collect()
    }

    /// Move the keyboard to the panel, starting on the objective in progress.
    fn focus_panel(&mut self) {
        let rows: Vec<Nav> = self.nav().into_iter().filter(|n| n.anchor.is_some()).collect();
        if rows.is_empty() {
            return;
        }
        let top = rows.iter().map(|n| n.rank).max().unwrap_or(0);
        let start = if top > 0 { rows.iter().position(|n| n.rank == top).unwrap_or(0) } else { rows.len() - 1 };
        // Focus the objective the row belongs to, so its tree is the one expanded.
        if let Some((i, _)) = self.objective_spans().into_iter().enumerate().find(|(_, (lo, hi))| start >= *lo && start < *hi) {
            self.panel_objective = i;
        }
        self.panel_focus = true;
        self.panel_sel = start;
        self.jump = rows[start].anchor;
    }

    /// Keys while the panel has focus. Returns false for keys it does not use.
    fn panel_key(&mut self, key: KeyEvent) -> bool {
        let (rows, spans) = self.nav_full();
        let anchors: Vec<i64> = rows.iter().filter_map(|n| n.anchor).collect();
        if anchors.is_empty() || key.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        let last = anchors.len() - 1;
        let page = self.view_h.saturating_sub(2).max(1) as i64;
        let before = self.panel_sel;
        // With several objectives, up/down stays inside the focused one; left/right
        // moves the focus between them. With one or none, the whole panel is one span.
        let span = if spans.len() > 1 { spans.get(self.panel_objective).copied() } else { None };
        match key.code {
            KeyCode::Left => {
                if spans.len() > 1 {
                    self.panel_objective = (self.panel_objective + spans.len() - 1) % spans.len();
                    self.panel_sel = spans[self.panel_objective].0;
                }
            }
            KeyCode::Right => {
                if spans.len() > 1 {
                    self.panel_objective = (self.panel_objective + 1) % spans.len();
                    self.panel_sel = spans[self.panel_objective].0;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.panel_sel = self.panel_sel.saturating_sub(1).max(span.map_or(0, |s| s.0)),
            KeyCode::Down | KeyCode::Char('j') => self.panel_sel = (self.panel_sel + 1).min(span.map_or(last, |s| s.1.saturating_sub(1))),
            KeyCode::Home | KeyCode::Char('g') => self.panel_sel = span.map_or(0, |s| s.0),
            KeyCode::End | KeyCode::Char('G') => self.panel_sel = span.map_or(last, |s| s.1.saturating_sub(1)),
            KeyCode::PageUp => self.scroll_by(page),
            KeyCode::PageDown => self.scroll_by(-page),
            KeyCode::Enter => self.panel_focus = false,
            KeyCode::Esc => {
                self.panel_focus = false;
                self.scroll = 0;
            }
            _ => return false,
        }
        self.panel_sel = self.panel_sel.min(last);
        if self.panel_sel != before || matches!(key.code, KeyCode::Home | KeyCode::End | KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right) {
            self.jump = Some(anchors[self.panel_sel]);
        }
        true
    }

    fn draw_panel(&mut self, f: &mut Frame, area: Rect) {
        let rows = self.nav();
        let count = rows.iter().filter(|n| n.anchor.is_some()).count();
        self.panel_sel = self.panel_sel.min(count.saturating_sub(1));
        let focus = self.panel_focus;
        let on_agent =
            focus && rows.iter().filter(|n| n.anchor.is_some()).nth(self.panel_sel).is_some_and(|n| n.open.is_some());
        let (panel, back, clear) = (
            self.keys.label(Action::Panel),
            self.keys.label(Action::Interrupt),
            self.keys.label(Action::ClearObjective),
        );
        let n_objectives = self.objectives().len();
        let hint = if focus {
            let wide = match on_agent {
                true => format!(" ↑↓ jump · enter open · {clear} clear · {back} live "),
                false => format!(" ↑↓ jump · {clear} clear · {back} live "),
            };
            // A narrow panel cannot fit the words; fall back to just the keys.
            if wide.chars().count() + 2 > area.width as usize {
                match on_agent {
                    true => format!(" ↑↓ · enter · {clear} clear "),
                    false => format!(" ↑↓ · {clear} clear "),
                }
            } else {
                wide
            }
        } else {
            format!(" {panel} ")
        };
        let title: String = if self.goal.is_some() || self.objective().is_some() {
            " objectives ".into()
        } else if rows.is_empty() {
            " activity ".into()
        } else if self.work.items.is_empty() {
            " agents ".into()
        } else if n_objectives > 1 {
            format!(" work {}/{} ", self.panel_objective.min(n_objectives - 1) + 1, n_objectives)
        } else {
            " work ".into()
        };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(if focus { Color::LightBlue } else { Color::DarkGray }))
            .title(title)
            .title_bottom(hint);
        let inner = block.inner(area);
        let width = inner.width.saturating_sub(1) as usize;
        let top_rank = rows.iter().map(|n| n.rank).max().unwrap_or(0);
        let mut lines: Vec<Line<'static>> = Vec::new();
        // The rows to keep in view: the selection, or the work in progress.
        let mut keep: Option<(usize, usize)> = None;
        let mut index = 0usize;
        for row in rows {
            if row.anchor.is_none() {
                if !lines.is_empty() {
                    lines.push(Line::default());
                }
                lines.push(Line::styled(format!(" {}", first_line(&row.text, width)), row.style));
                continue;
            }
            let selected = focus && index == self.panel_sel;
            let pad = " ".repeat(row.indent);
            let room = width.saturating_sub(3 + row.indent).max(8);
            let mut pieces = wrap(&row.text, room);
            if selected && !row.detail.is_empty() {
                pieces.extend(wrap(&row.detail, room));
            }
            // A subagent takes one line until it is selected.
            let limit = if selected { 12 } else if row.open.is_some() { 1 } else { 3 };
            let start = lines.len();
            for (i, piece) in pieces.iter().take(limit).enumerate() {
                let cut = i + 1 == limit && pieces.len() > limit;
                let mark = if i == 0 { row.mark } else { " " };
                let body = format!("{piece}{}", if cut { "…" } else { "" });
                if selected {
                    let text = format!(" {pad}{mark} {body}");
                    let padded = format!("{text:<w$}", w = inner.width as usize);
                    lines.push(Line::styled(padded, Style::new().fg(Color::Black).bg(Color::LightBlue)));
                } else {
                    lines.push(Line::from(vec![
                        Span::raw(format!(" {pad}")),
                        Span::styled(mark, row.mark_style),
                        Span::styled(format!(" {body}"), row.style),
                    ]));
                }
            }
            if selected || (!focus && keep.is_none() && top_rank > 0 && row.rank == top_rank) {
                keep = Some((start, lines.len()));
            }
            index += 1;
        }
        // The activity visualiser at the foot: its strips only when there is room
        // for them beside what is listed, all of it when nothing is.
        let total = inner.height as usize;
        let strips = 1 + 1 + 5;
        let (rows, with_strips) = if lines.is_empty() {
            (total.saturating_sub(strips).clamp(2, viz::ROWS_ALONE), total >= strips + 2)
        } else if total >= lines.len() + strips + viz::ROWS || total >= 26 {
            (viz::ROWS, true)
        } else {
            (viz::ROWS, false)
        };
        let viz_h = 1 + rows + 1 + if with_strips { 5 } else { 0 };
        // In a very short panel, what is listed comes first.
        let viz_h = if total >= viz_h + 3 || lines.is_empty() { viz_h.min(total) } else { 0 };
        // The cluster strip over the meter: a summary and a node a line, as
        // many as there is room for beside what is listed, never more than
        // eight; left out of a panel too short to hold it and three lines of
        // work.
        let strip_h = match &self.k8s_strip {
            Some(v) => {
                let want = (v.strip_height() + 1).min(9);
                let spare = total.saturating_sub(viz_h + lines.len().min(3));
                if spare >= 3 { want.min(spare) } else { 0 }
            }
            None => 0,
        };
        let room = total - viz_h - strip_h;
        let offset = match keep {
            Some((first, end)) if end > room => (end - room).min(first),
            _ => 0,
        };
        let shown: Vec<Line<'static>> = lines.into_iter().skip(offset).take(room).collect();
        f.render_widget(Paragraph::new(shown).block(block), area);
        self.k8s_strip_at = None;
        if strip_h > 0
            && let Some(view) = &self.k8s_strip
        {
            let at = Rect { x: inner.x, y: inner.y + room as u16, width: inner.width, height: strip_h as u16 };
            let w = inner.width.saturating_sub(2) as usize;
            let mut shown: Vec<Line<'static>> = vec![Line::styled(format!(" {}", fit_rule("cluster", inner.width as usize - 1)), Style::new().fg(Color::DarkGray))];
            for runs in view.strip(w, strip_h - 1) {
                let mut spans = vec![Span::raw(" ")];
                spans.extend(runs.into_iter().map(|(tone, text)| Span::styled(text, k8s_style(tone))));
                shown.push(Line::from(spans));
            }
            f.render_widget(Paragraph::new(shown), at);
            self.k8s_strip_at = Some(at);
        }
        if viz_h > 0 {
            let at = Rect { x: inner.x, y: inner.y + (room + strip_h) as u16, width: inner.width, height: viz_h as u16 };
            f.render_widget(Paragraph::new(self.viz.lines(inner.width as usize, rows, with_strips)), at);
        }
    }

    // ---- drawing ----------------------------------------------------------

    /// The paste chip to preview while the pointer is over the input, if any.
    /// A cell on a chip previews that paste; anywhere else on the input, the latest one.
    fn preview_at(&self, x: u16, y: u16) -> Option<char> {
        if !self.cfg.tui.mouse || !matches!(self.overlay, Overlay::None) || !self.approvals.is_empty() || self.quick.is_some() {
            return None;
        }
        if !self.input.has_paste() || !self.input_at.contains(Position { x, y }) {
            return None;
        }
        let width = self.input_at.width.saturating_sub(4) as usize;
        let row = y.saturating_sub(self.input_at.y + 1) as usize + self.input_scroll;
        let col = x.saturating_sub(self.input_at.x + 2) as usize;
        self.input.chip_at(width, row, col).or_else(|| self.input.last_marker())
    }

    /// Remember where the pointer is, and redraw when the paste preview changes.
    fn note_pointer(&mut self, x: u16, y: u16) {
        self.mouse_at = Some((x, y));
        let next = self.preview_at(x, y);
        if next != self.preview_marker {
            self.preview_marker = next;
            self.dirty = true;
        }
    }

    fn draw(&mut self, f: &mut Frame, area: Rect) {
        self.input.prune();
        let (input_lines, cursor) = self.input.layout(area.width.saturating_sub(4) as usize);
        let input_h = input_lines.len().clamp(1, 8) as u16 + 2;
        let approval_h = match self.approvals.front() {
            Some(a) => (wrap(&a.summary, area.width.saturating_sub(2) as usize).len().min(14) as u16 + 3).min(area.height / 2),
            None => 0,
        };
        let [header, body, approval, input, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(approval_h),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_header(f, header);
        // The explorer on the left, when it is shown and there is room for it.
        let (files_w, panel_w) = self.sides(area.width);
        let body = if files_w > 0 {
            let [left, rest] = Layout::horizontal([Constraint::Length(files_w), Constraint::Min(40)]).areas(body);
            self.draw_files(f, left);
            rest
        } else {
            self.files_focus = false;
            body
        };
        self.panel_visible = panel_w > 0;
        if !self.panel_visible {
            self.panel_focus = false;
        }
        if self.panel_visible {
            let [main, side] = Layout::horizontal([Constraint::Min(40), Constraint::Length(panel_w)]).areas(body);
            self.draw_transcript(f, main);
            self.draw_panel(f, side);
        } else {
            self.draw_transcript(f, body);
        }
        if approval_h > 0 {
            self.draw_approval(f, approval);
        }
        self.input_at = input;
        self.input_scroll = input_scroll(cursor.0, input_h);
        self.draw_input(f, input, &input_lines, cursor);
        self.draw_status(f, status);
        self.draw_quick(f, input, input.y - area.y);
        self.draw_overlay(f, area);
        self.draw_paste_preview(f, area);
    }

    /// A small box over the input, with the top of the paste under the pointer.
    fn draw_paste_preview(&self, f: &mut Frame, screen: Rect) {
        let (x, y) = self.mouse_at.unwrap_or((0, 0));
        let Some(marker) = self.preview_at(x, y) else { return };
        let Some(held) = self.input.paste_body(marker) else { return };
        let image = self.input.paste_is_image(marker);
        let text = if image { image_chip_path(held) } else { held };
        let n = text.lines().count();
        let max_inner = screen.width.saturating_sub(4).min(68) as usize;
        if max_inner < 12 || self.input_at.y < 4 {
            return;
        }
        // One column of padding sits in front of each line, so the text is clipped to leave room for it.
        let text_w = max_inner.saturating_sub(1);
        let mut rows: Vec<String> = text.lines().take(10).map(|l| clip_width(l, text_w)).collect();
        let more = n.saturating_sub(rows.len());
        if more > 0 {
            rows.push(format!("… {more} more"));
        }
        if rows.is_empty() {
            rows.push("(empty)".to_string());
        }
        let title = if image { " image ".to_string() } else { format!(" pasted {n} lines ") };
        let inner_w = rows.iter().map(|l| l.chars().count() + 1).max().unwrap_or(16).max(title.chars().count()).min(max_inner) as u16;
        let width = (inner_w + 2).min(screen.width);
        let height = (rows.len() as u16 + 2).min(self.input_at.y);
        if height < 3 {
            return;
        }
        let y = self.input_at.y.saturating_sub(height);
        let x = self.input_at.x.min(screen.width.saturating_sub(width));
        let rect = Rect { x, y, width, height };
        let block = UiBlock::bordered()
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::new().fg(Color::Cyan))
            .title(Span::styled(title, Style::new().fg(Color::Black).bg(Color::Cyan)));
        let room = height.saturating_sub(2) as usize;
        let lines: Vec<Line> = rows.into_iter().take(room).map(|l| Line::raw(format!(" {l}"))).collect();
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(lines).block(block), rect);
    }

    /// The quick bar and the tab it lives in. The tab is always there, on the right of the
    /// input's frame: it says the bar exists and how to call it up. Called up, the bar slides
    /// out of the tab to the left as a drawer standing on the input: its own frame with what
    /// the keys do, the strip of commands with the one chosen lit, and what that one does.
    fn draw_quick(&mut self, f: &mut Frame, input: Rect, above: u16) {
        // A window or a question that came up meanwhile has the screen and the keys.
        if !matches!(self.overlay, Overlay::None) || !self.approvals.is_empty() || above < 3 {
            self.close_quick();
        }
        let colour = Color::Magenta;
        let badge = Style::new().fg(Color::Black).bg(colour).add_modifier(Modifier::BOLD);
        // The tab, where the input's frame has room for it beside its own title.
        self.tell_quick();
        // Away, the tab says how the bar is called up: its key, where it has one.
        let idle = match self.keys.label(Action::Super).as_str() {
            "unbound" => quick::TAB_IDLE.to_string(),
            key => format!(" ◆ super · {} ", key.split(" / ").next().unwrap_or(key)),
        };
        // While a `!` command is typed or runs, the tab is the shell's: chevrons march across it.
        let shell = (self.quick.is_none() && (self.shell_typed() || !self.shells.is_empty())).then(|| {
            let march = render::SHELL_MARCH[(self.spin / 2) % render::SHELL_MARCH.len()];
            match self.on_host() {
                Some(host) => format!(" {march} shell {} {} ", render::REMOTE_MARK, first_line(&host, 16)),
                None => format!(" {march} shell "),
            }
        });
        let idle = shell.clone().unwrap_or(idle);
        let label = if self.quick.is_some() { quick::TAB_ACTIVE } else { idle.as_str() };
        let tab_w = label.chars().count() as u16;
        self.quick_tab = Rect::default();
        if input.width >= tab_w + 50 {
            let tab = Rect { x: input.x + input.width - 2 - tab_w, y: input.y, width: tab_w, height: 1 };
            let style = match (&shell, self.on_host()) {
                (Some(_), Some(_)) => Style::new().fg(Color::Black).bg(render::REMOTE).add_modifier(Modifier::BOLD),
                (Some(_), None) => Style::new().fg(Color::Black).bg(render::SHELL).add_modifier(Modifier::BOLD),
                _ if self.quick.is_some() => badge,
                _ => Style::new().fg(colour),
            };
            f.render_widget(Paragraph::new(label).style(style), tab);
            self.quick_tab = tab;
        }
        let Some(bar) = &self.quick else { return };
        // The drawer's right edge stays over the tab; its left edge runs out to the left edge of
        // the input as it slides.
        let from = if self.quick_tab.width > 0 { self.quick_tab.x.saturating_sub(1) } else { input.x };
        let out = quick::slid(self.quick_since.elapsed(), self.quick_slide);
        let x = from - ((from - input.x) as f64 * out).round() as u16;
        let area = Rect { x, y: input.y - 3, width: input.x + input.width - x, height: 3 };
        let border = Style::new().fg(colour);
        // The sections stand on the frame after the badge, the one showing lit.
        let named = (area.width as usize).saturating_sub(2 + 10 + 6);
        let mut title = vec![Span::styled(" ◆ SUPER ", badge), Span::styled("─", border)];
        let mut tabs = Vec::new();
        let mut x = area.x + 1 + 10;
        for (text, section, showing) in bar.tabs(named) {
            let w = text.chars().count() as u16;
            tabs.push((Rect { x, y: area.y, width: w, height: 1 }, section));
            title.push(Span::styled(text, if showing { badge } else { border }));
            x += w;
        }
        let mut block = UiBlock::new()
            .borders(ratatui::widgets::Borders::TOP | ratatui::widgets::Borders::LEFT | ratatui::widgets::Borders::RIGHT)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(border)
            .title(Line::from(title));
        if area.width >= 24 {
            block = block.title(Line::styled(" esc ", Style::new().fg(Color::DarkGray)).right_aligned());
        }
        let inner = block.inner(area);
        self.quick_at = inner;
        self.quick_tabs = tabs;
        let width = inner.width as usize;
        let lit = Style::new().fg(Color::Black).bg(colour).add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        let strip: Vec<Span> = bar
            .pieces(width)
            .into_iter()
            .map(|(text, look)| match look {
                quick::Look::Plain => Span::raw(text),
                quick::Look::Lit => Span::styled(text, lit),
                quick::Look::Off => Span::styled(text, dim),
                quick::Look::LitOff => Span::styled(text, Style::new().fg(Color::Black).bg(Color::DarkGray)),
            })
            .collect();
        // With the mouse off there is nothing to move across it.
        let idle = if self.cfg.tui.mouse { "move the mouse across, or type a letter" } else { "type a letter, or ←/→" };
        let about = format!(" {}", first_line(&bar.about().unwrap_or_else(|| idle.to_string()), width.saturating_sub(2)));
        // What the keys do, at the end of the line, where what is said leaves room for it.
        let keys = bar.keys_hint();
        let gap = width.saturating_sub(about.chars().count() + keys.chars().count() + 1);
        let mut under = vec![Span::styled(about, border)];
        if gap >= 3 {
            under.push(Span::raw(" ".repeat(gap)));
            under.push(Span::styled(keys, dim));
        }
        let (left, right) = bar.more(width);
        f.render_widget(Clear, area);
        f.render_widget(Paragraph::new(vec![Line::from(strip), Line::from(under)]).block(block), area);
        // Where the strip runs on out of sight, the frame beside it says so.
        if left && area.width > 2 {
            f.render_widget(Paragraph::new("‹").style(badge), Rect { x: area.x, y: inner.y, width: 1, height: 1 });
        }
        if right && area.width > 2 {
            f.render_widget(Paragraph::new("›").style(badge), Rect { x: area.x + area.width - 1, y: inner.y, width: 1, height: 1 });
        }
    }

    /// The working directory, home-relative and cut from the left to fit.
    fn short_cwd(&self, max: usize) -> String {
        let dir = self.session.as_ref().map(|s| s.cwd.as_str()).unwrap_or(&self.cwd);
        let home = home().to_string_lossy().into_owned();
        let shown = match dir.strip_prefix(&home) {
            Some(rest) if !home.is_empty() && home != "/" => format!("~{rest}"),
            _ => dir.to_string(),
        };
        let len = shown.chars().count();
        if len <= max.max(8) {
            shown
        } else {
            format!("…{}", shown.chars().skip(len - max.max(8) + 1).collect::<String>())
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        // At work on another machine: its name beside narsil's own, where it cannot be missed.
        let host = self.on_host().map(|host| format!(" {} ssh {} ", render::REMOTE_MARK, first_line(&host, 28))).unwrap_or_default();
        let title_room = (area.width as usize / 2).saturating_sub(12 + host.chars().count()).max(10);
        let title = match &self.session {
            Some(s) if s.parent_id.is_some() => {
                first_line(&format!("⤷ subagent {} · {}", s.agent_name.as_deref().unwrap_or("?"), s.title), title_room)
            }
            Some(s) if !s.title.is_empty() => first_line(&s.title, title_room),
            Some(_) => "untitled".into(),
            None => "new session".into(),
        };
        let room = (area.width as usize / 2).saturating_sub(12);
        let right = match &self.session {
            Some(s) => format!("{} · {} ", s.id, self.short_cwd(room)),
            None => format!("{} ", self.short_cwd(room)),
        };
        let left = format!(" narsil {host} {title}");
        let gap = (area.width as usize).saturating_sub(left.chars().count() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(" narsil ", Style::new().fg(Color::Black).bg(Color::LightBlue).add_modifier(Modifier::BOLD)),
            Span::styled(host, Style::new().fg(Color::Black).bg(render::REMOTE).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {title}"), Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(" ".repeat(gap)),
            Span::styled(right, Style::new().fg(if self.on_host().is_some() { render::REMOTE } else { Color::DarkGray })),
        ]);
        f.render_widget(Paragraph::new(line), area);
    }

    /// The conversation laid out `width` wide: every line of it, how each came to be, and
    /// the `[Copy]` tags among them. With an `anchor`, where the first message at or after
    /// it lies.
    fn lay_transcript(&mut self, width: usize, anchor: Option<i64>) -> Laid {
        let mut target: Option<(i64, usize, usize)> = None; // (message id, first line, end line)
        let cwd = self.session.as_ref().map(|s| s.cwd.clone()).unwrap_or_default();
        let mut all: Vec<Line<'static>> = Vec::new();
        let mut marks: Vec<Mark> = Vec::new();
        // Every [Copy] tag in the transcript: (absolute line, first column, end column, text).
        let mut copies: Vec<(usize, u16, u16, String)> = Vec::new();
        let mut acts: Vec<(usize, u16, u16, PromptHit)> = Vec::new();
        let mut prev_compact = true;
        for e in &mut self.entries {
            if !self.show_thinking && matches!(e.item, Item::Thinking { .. }) {
                continue;
            }
            let compact = matches!(e.item, Item::Tool { .. } | Item::Note { .. } | Item::Thinking { .. });
            let msg_id = e.msg_id;
            let (lines, boxes, line_marks) = e.laid(width, self.expanded, self.spin, &cwd);
            if lines.is_empty() {
                continue;
            }
            let grouped = compact && prev_compact;
            if !all.is_empty() && !grouped {
                all.push(Line::default());
            }
            let start = all.len();
            marks.resize(start, Mark::default());
            all.extend(lines.iter().cloned());
            marks.extend(line_marks.iter().cloned());
            copies.extend(boxes.iter().map(|b| (start + b.line, b.col_start, b.col_end, b.text.clone())));
            if let Item::User { text } = &e.item {
                let prompt = text.trim_end();
                if !prompt.is_empty() {
                    let (line, copy_from, copy_to, retry_from, retry_to) = prompt_act_line();
                    let at = all.len();
                    all.push(line);
                    // The window's own line: a selection across it copies nothing and adds no line.
                    marks.push(Mark { lead: u16::MAX, cont: Some(String::new()) });
                    let prompt = prompt.to_string();
                    acts.push((at, copy_from, copy_to, PromptHit::Copy(prompt.clone())));
                    acts.push((at, retry_from, retry_to, PromptHit::Retry(prompt)));
                }
            }
            prev_compact = compact;
            if let Some(a) = anchor {
                match &mut target {
                    None if msg_id != 0 && msg_id >= a => target = Some((msg_id, start, all.len())),
                    Some((id, _, end)) if *id == msg_id => *end = all.len(),
                    _ => {}
                }
            }
        }
        if self.show_thinking && !self.stream_thinking.trim().is_empty() && self.stream.is_empty() {
            let tail = self.stream_thinking.trim().lines().last().unwrap_or("");
            all.push(Line::styled(
                format!("∴ {}", first_line(tail, width.saturating_sub(4))),
                Style::new().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
            ));
        }
        if !self.stream.is_empty() {
            if !all.is_empty() {
                all.push(Line::default());
            }
            let (lines, _, line_marks) = markdown_laid(&self.stream, width);
            marks.resize(all.len(), Mark::default());
            all.extend(lines);
            marks.extend(line_marks);
        }
        if all.is_empty() {
            all = self.welcome(width);
        }
        marks.resize(all.len(), Mark::default());
        Laid { lines: all, marks, copies, acts, target }
    }

    fn draw_transcript(&mut self, f: &mut Frame, area: Rect) {
        let inner = Rect { x: area.x + 1, y: area.y, width: area.width.saturating_sub(2), height: area.height };
        let width = inner.width as usize;
        let height = inner.height as usize;
        self.view_h = height;
        // Where the panel's selection lives in the transcript: the entries of the
        // first message at or after its anchor.
        let jump = self.jump.take();
        let selected = if self.panel_focus { self.nav_anchors().get(self.panel_sel).copied() } else { None };
        let Laid { lines: all, marks, copies, acts, target } = self.lay_transcript(width, jump.or(selected));
        // Scrolled back, the page being read holds still: what is written meanwhile at the end
        // puts the end further off, and does not move what is on screen.
        if self.scroll > 0 && self.drawn.1 == width {
            self.scroll = (self.scroll + all.len()).saturating_sub(self.drawn.0).max(1);
        }
        self.drawn = (all.len(), width);
        let max_scroll = all.len().saturating_sub(height);
        if let (Some(_), Some((_, first, _))) = (jump, target) {
            // Put the target near the top of the view, with a line of context above it.
            self.scroll = max_scroll.saturating_sub(first.saturating_sub(1));
        }
        self.scroll = self.scroll.min(max_scroll);
        let start = max_scroll - self.scroll;
        self.text_at = inner;
        self.text_top = start;
        // What the mouse has picked out, on the lines showing: (row, first column, end column).
        let lit: Vec<(u16, u16, u16)> = match &self.select {
            Some(sel) if sel.shown => (start..(start + height).min(all.len()))
                .filter_map(|at| {
                    let (from, to) = select::reach(&select::plain(&all[at]), &marks[at], sel.span(), at)?;
                    Some(((at - start) as u16, from, to.min(inner.width)))
                })
                .filter(|(_, from, to)| from < to)
                .collect(),
            _ => Vec::new(),
        };
        let visible: Vec<Line<'static>> = all.into_iter().skip(start).take(height).collect();
        f.render_widget(Paragraph::new(visible), inner);
        for (row, from, to) in lit {
            let cells = Rect { x: inner.x + from, y: inner.y + row, width: to - from, height: 1 };
            f.buffer_mut().set_style(cells, Style::new().add_modifier(Modifier::REVERSED));
        }
        // Only the tags on screen can be clicked: map each to its cell.
        self.copy_hits = copies
            .into_iter()
            .filter(|(line, ..)| (start..start + height).contains(line))
            .map(|(line, col_start, col_end, text)| {
                let row = inner.y + (line - start) as u16;
                (row, inner.x + col_start, inner.x + col_end, text)
            })
            .collect();
        self.prompt_hits = acts
            .into_iter()
            .filter(|(line, ..)| (start..start + height).contains(line))
            .map(|(line, col_start, col_end, hit)| {
                let row = inner.y + (line - start) as u16;
                (row, inner.x + col_start, inner.x + col_end, hit)
            })
            .collect();
        if let (true, Some((_, first, end))) = (self.panel_focus, target) {
            // Mark the selected stretch of conversation in the left margin.
            for line in first.max(start)..end.min(start + height) {
                let spot = Rect { x: area.x, y: area.y + (line - start) as u16, width: 1, height: 1 };
                f.render_widget(Paragraph::new(Span::styled("▌", Style::new().fg(Color::LightBlue))), spot);
            }
        }
        if self.scroll > 0 {
            let tag = format!(" ↓ {} more ", self.scroll);
            let w = tag.chars().count() as u16;
            if area.width > w + 2 && area.height > 1 {
                let spot = Rect { x: area.x + area.width - w - 1, y: area.y + area.height - 1, width: w, height: 1 };
                f.render_widget(Paragraph::new(Line::styled(tag, Style::new().fg(Color::Black).bg(Color::Yellow))), spot);
            }
        }
    }

    fn welcome(&self, width: usize) -> Vec<Line<'static>> {
        let dim = Style::new().fg(Color::DarkGray);
        let mut lines = vec![
            Line::default(),
            Line::styled("narsil", Style::new().add_modifier(Modifier::BOLD).fg(Color::LightBlue)),
            Line::styled(format!("model {}   ·   {}", self.model_in_use(), self.short_cwd(width.saturating_sub(30))), dim),
            Line::default(),
        ];
        let tips = "Type a message and press enter. The agent can run shell commands and edit files here.\n\
                    /goal <objective> sets it working unattended.  /sessions resumes earlier work.  /help lists everything.";
        lines.extend(wrap(tips, width).into_iter().map(|l| Line::styled(l, dim)));
        lines
    }

    fn draw_approval(&self, f: &mut Frame, area: Rect) {
        let Some(a) = self.approvals.front() else { return };
        let who = a.agent.as_deref().map(|n| format!("subagent {n} ")).unwrap_or_default();
        let more = if self.approvals.len() > 1 { format!(" (+{} waiting)", self.approvals.len() - 1) } else { String::new() };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::Yellow))
            .title(format!(" {who}wants to run {}{more} ", a.tool));
        let inner = block.inner(area);
        let room = inner.height.saturating_sub(1) as usize;
        let mut lines: Vec<Line> = wrap(&a.summary, inner.width as usize).into_iter().take(room).map(Line::raw).collect();
        // The machine it would happen on, when that is not this one, stands out.
        if let Some(first) = lines.first_mut().filter(|_| a.summary.starts_with(render::REMOTE_MARK)) {
            *first = first.clone().style(Style::new().fg(render::REMOTE).add_modifier(Modifier::BOLD));
        }
        lines.push(Line::from(vec![
            Span::styled("y", Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)),
            Span::raw(" allow   "),
            Span::styled("a", Style::new().fg(Color::Green).add_modifier(Modifier::BOLD)),
            Span::raw(format!(" always allow {} in this session   ", a.tool)),
            Span::styled("n", Style::new().fg(Color::Red).add_modifier(Modifier::BOLD)),
            Span::raw(" deny"),
        ]));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn draw_input(&self, f: &mut Frame, area: Rect, lines: &[String], cursor: (usize, usize)) {
        let (title, color) = if self.recorder.is_some() {
            (" ● recording: F2 to stop ".to_string(), Color::Red)
        } else if self.transcribing {
            (" transcribing… ".to_string(), Color::Yellow)
        } else if !self.approvals.is_empty() {
            (" waiting for your decision above ".to_string(), Color::Yellow)
        } else if let Some(s) = self.session.as_ref().filter(|s| s.parent_id.is_some()) {
            let name = s.agent_name.as_deref().unwrap_or("?");
            let stop = if self.run_state == "running" { " · /pause stops it" } else { "" };
            let back = self.keys.label(Action::Interrupt);
            (format!(" subagent {name}: {back} back to its parent{stop} · enter sends it a message "), Color::Magenta)
        } else if self.shell_typed() {
            // A shell command of the user's own: the frame says so, and where it would run.
            let unseen = if self.run_state == "running" { " · the agent is at work and will not see it" } else { "" };
            match self.on_host() {
                Some(host) => (format!(" ! shell command · {} enter runs it on {host}, over ssh{unseen} ", render::REMOTE_MARK), render::REMOTE),
                None => (format!(" ! shell command · enter runs it here, in {}{unseen} ", self.short_cwd(40)), render::SHELL),
            }
        } else if self.run_state == "running" {
            let stop = self.keys.label(Action::Interrupt);
            (format!(" working: {stop} interrupts, enter queues a message "), Color::DarkGray)
        } else if let Some(host) = self.on_host() {
            (format!(" {} on {host}, over ssh · enter send · alt+enter new line · /ssh ", render::REMOTE_MARK), render::REMOTE)
        } else {
            (" enter send · alt+enter new line · /help ".to_string(), Color::DarkGray)
        };
        // While a command is being typed, the title lists what fits instead.
        let typed = self.completing.as_ref().map(|(typed, _)| typed.as_str()).unwrap_or(&self.input.text);
        // The super tab has the right end of the frame.
        let room = (area.width.saturating_sub(6) as usize).saturating_sub(self.quick_tab.width as usize + 1);
        let fits = complete::hint(typed, room).or_else(|| complete::cd_typed(typed).and_then(|part| complete::cd_hint(part, std::path::Path::new(&self.here()), room)));
        let (title, color) = match fits {
            Some(hint) if self.approvals.is_empty() => (format!(" {hint} "), Color::LightBlue),
            _ => (title, color),
        };
        let block = UiBlock::bordered().border_style(Style::new().fg(color)).title(title);
        let inner = block.inner(area);
        let room = inner.height as usize;
        let first = input_scroll(cursor.0, area.height);
        let ghost = self.ghost().filter(|_| lines.len() == 1);
        let shell = self.shell_typed();
        let shown: Vec<Line> = lines
            .iter()
            .enumerate()
            .skip(first)
            .take(room)
            .map(|(n, l)| {
                // The `!` that makes it a command stands out from the command.
                if shell && n == 0 && l.starts_with('!') {
                    return Line::from(vec![
                        Span::raw(" "),
                        Span::styled("!", Style::new().fg(Color::Black).bg(color).add_modifier(Modifier::BOLD)),
                        Span::raw(l[1..].to_string()),
                    ]);
                }
                let mut spans = vec![Span::raw(" ")];
                spans.extend(chip_spans(l));
                if let Some(rest) = &ghost {
                    spans.push(Span::styled(rest.clone(), Style::new().fg(Color::DarkGray)));
                }
                Line::from(spans)
            })
            .collect();
        f.render_widget(Paragraph::new(shown).block(block), area);
        if matches!(self.overlay, Overlay::None) && self.approvals.is_empty() {
            let x = inner.x + 1 + cursor.1 as u16;
            let y = inner.y + (cursor.0 - first) as u16;
            if x < inner.x + inner.width && y < inner.y + inner.height {
                f.set_cursor_position(Position::new(x, y));
            }
        }
    }

    fn draw_status(&self, f: &mut Frame, area: Rect) {
        let (mut left, style) = match self.run_state.as_str() {
            "running" => (format!(" {} working", SPINNER[self.spin % SPINNER.len()]), Style::new().fg(Color::Yellow)),
            _ if !self.shells.is_empty() => {
                let stop = self.keys.label(Action::Interrupt);
                (format!(" {} running your command: {stop} stops it", SPINNER[self.spin % SPINNER.len()]), Style::new().fg(render::SHELL))
            }
            "interrupted" => (" ⏸ interrupted: /continue to resume".to_string(), Style::new().fg(Color::Magenta)),
            _ => (" ● ready".to_string(), Style::new().fg(Color::Green)),
        };
        if let Some(g) = &self.goal {
            left.push_str(&format!("  ·  goal {} (turn {})", g.status, g.iterations));
        }
        let agents = self.my_agents();
        let (working, queued) = (
            agents.iter().filter(|a| a.state == "running").count(),
            agents.iter().filter(|a| a.state == "queued").count(),
        );
        if working + queued > 0 {
            left.push_str(&format!("  ·  {working} subagent{} working", if working == 1 { "" } else { "s" }));
            if queued > 0 {
                left.push_str(&format!(", {queued} queued"));
            }
        }
        if let Some((text, _)) = &self.flash {
            left.push_str(&format!("  ·  {text}"));
        }
        let right = match &self.session {
            Some(s) if self.meter.calls > 0 => {
                format!("ctx {} · {} · {} · {} ", fmt_tokens(s.context_tokens), crate::usage::meter(&self.meter), s.perm_mode, s.model)
            }
            Some(s) => format!("ctx {} · {} · {} ", fmt_tokens(s.context_tokens), s.perm_mode, s.model),
            None => format!("{} · {} ", self.pending_mode.as_deref().unwrap_or(&self.cfg.permissions.mode), self.model_in_use()),
        };
        // The Obsidian vault, when one is set: there, away, and how much of it is closed.
        let closed = self.cfg.obsidian.exclude.iter().filter(|e| !e.trim().is_empty()).count();
        let (vault, vault_style) = match self.vault {
            Some((true, _)) if closed > 0 => (format!("{} vault, {closed} closed · ", render::VAULT_MARK), Style::new().fg(render::VAULT)),
            Some((true, _)) => (format!("{} vault · ", render::VAULT_MARK), Style::new().fg(render::VAULT)),
            Some((false, _)) => (format!("{} vault away · ", render::VAULT_MARK), Style::new().fg(Color::Yellow)),
            None => (String::new(), Style::new()),
        };
        // A phone that is connected: said by name, and loudly when it is in this very session.
        let in_here = self.phone_here(&self.phones);
        let (phone, phone_style) = match self.phones.as_slice() {
            [] => (String::new(), Style::new()),
            [one] if in_here => (format!("{} {} is here · ", render::PHONE_MARK, first_line(&one.name, 20)), Style::new().fg(render::PHONE).add_modifier(Modifier::BOLD)),
            [one] => (format!("{} {} · ", render::PHONE_MARK, first_line(&one.name, 20)), Style::new().fg(render::PHONE)),
            many if in_here => (format!("{} {} phones, one here · ", render::PHONE_MARK, many.len()), Style::new().fg(render::PHONE).add_modifier(Modifier::BOLD)),
            many => (format!("{} {} phones · ", render::PHONE_MARK, many.len()), Style::new().fg(render::PHONE)),
        };
        // The machine the session works on, when it is not this one.
        let host = self.on_host().map(|host| format!("{} ssh {} · ", render::REMOTE_MARK, first_line(&host, 28))).unwrap_or_default();
        let width = area.width as usize;
        let room = width.saturating_sub(right.chars().count() + vault.chars().count() + host.chars().count() + phone.chars().count() + 1);
        let left = if left.chars().count() > room { format!("{}…", left.chars().take(room.saturating_sub(1)).collect::<String>()) } else { left };
        let gap = width.saturating_sub(left.chars().count() + vault.chars().count() + host.chars().count() + phone.chars().count() + right.chars().count());
        let line = Line::from(vec![
            Span::styled(left, style),
            Span::raw(" ".repeat(gap)),
            Span::styled(phone, phone_style),
            Span::styled(host, Style::new().fg(render::REMOTE).add_modifier(Modifier::BOLD)),
            Span::styled(vault, vault_style),
            Span::styled(right, Style::new().fg(Color::DarkGray)),
        ]);
        f.render_widget(Paragraph::new(line), area);
    }

    /// The /trace window: the steps, the whole of the one under the cursor, and where the time went.
    fn draw_trace(&self, f: &mut Frame, area: Rect) {
        let Some(view) = &self.trace else { return };
        let now = crate::telemetry::now_ms();
        let rows = self.trace_rows();
        let w = area.width.saturating_sub(4).clamp(40, 160).min(area.width);
        let h = area.height.saturating_sub(2).max(12).min(area.height);
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let dim = Style::new().fg(Color::DarkGray);
        let accent = Style::new().fg(Color::LightBlue);
        let mut hint = String::from("↑↓ step · ←→ fold · pgup/pgdn read the detail · enter go to it · e failures · f follow · esc");
        if hint.chars().count() + 4 > w as usize {
            hint = "↑↓ ←→ · pgup/pgdn · enter · e · f · esc".into();
        }
        let block = UiBlock::bordered()
            .border_style(accent)
            .title(format!(" trace · {} ", first_line(&trace::headline(&view.spans, now), w.saturating_sub(12) as usize)))
            .title_bottom(format!(" {hint} "));
        let inner = block.inner(rect);
        f.render_widget(Clear, rect);
        f.render_widget(block, rect);
        if inner.height < 9 || inner.width < 30 {
            return;
        }
        // Three windows: the steps, the step under the cursor, and where the time went. Side by
        // side where there is the width for it, one above the other where there is not.
        let strip = Rect { y: inner.y + inner.height - 3, height: 3, ..inner };
        let body = Rect { height: inner.height - 3, ..inner };
        let (steps, detail) = if body.width >= 116 {
            let left = body.width * 46 / 100;
            (Rect { width: left, ..body }, Rect { x: body.x + left, width: body.width - left, ..body })
        } else {
            let top = (body.height * 52 / 100).max(5);
            (Rect { height: top, ..body }, Rect { y: body.y + top, height: body.height - top, ..body })
        };

        // The steps.
        let at = rows.iter().position(|r| r.id == view.sel).unwrap_or(0);
        let mut title = format!(" steps {}/{} ", if rows.is_empty() { 0 } else { at + 1 }, rows.len());
        if view.failed_only {
            title.push_str("· failures only ");
        }
        if view.follow {
            title.push_str("· following ");
        }
        let steps_block = UiBlock::bordered().border_style(dim).title(title).title_top(Line::from(" model    tool ").right_aligned());
        let room = steps_block.inner(steps);
        let (width, height) = (room.width as usize, room.height as usize);
        let from = at.saturating_sub(height / 2).min(rows.len().saturating_sub(height));
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .skip(from)
            .take(height)
            .map(|(i, r)| {
                let fold = match (r.foldable, r.folded) {
                    (true, true) => "▸",
                    (true, false) => "▾",
                    _ => " ",
                };
                let (mark, mark_style) = match (r.kind, r.state) {
                    (_, trace::State::Running) => (SPINNER[self.spin % SPINNER.len()], Style::new().fg(Color::Yellow)),
                    (_, trace::State::Failed) => ("✗", Style::new().fg(Color::Red)),
                    (trace::Kind::Run, _) => ("●", accent),
                    (trace::Kind::Agent, _) => ("◆", Style::new().fg(Color::Magenta)),
                    (trace::Kind::Wait, _) => ("⏸", dim),
                    (trace::Kind::Other, _) => ("·", dim),
                    _ => ("✓", Style::new().fg(Color::Green)),
                };
                let number = if r.number > 0 { format!("{:>2} ", r.number) } else { String::new() };
                let lead = format!(" {}{fold}", "  ".repeat(r.depth));
                let time = |ms: Option<i64>| ms.map(crate::telemetry::fmt_ms).unwrap_or_default();
                let times = format!("{:>8}{:>8} ", time(r.model_ms), time(r.tool_ms));
                let title_room = width.saturating_sub(lead.chars().count() + 2 + number.chars().count() + times.chars().count()).max(8);
                let title = format!("{:<title_room$}", first_line(&r.title, title_room));
                let title_style = match (r.kind, r.state) {
                    (_, trace::State::Failed) => Style::new().fg(Color::Red),
                    (trace::Kind::Run, _) => Style::new().add_modifier(Modifier::BOLD),
                    (trace::Kind::Agent, _) => Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                    (trace::Kind::Wait | trace::Kind::Other, _) => dim,
                    _ => Style::new(),
                };
                if i == at {
                    let whole = format!("{lead}{mark} {number}{title}{times}");
                    return Line::styled(format!("{whole:<width$}"), Style::new().bg(Color::LightBlue).fg(Color::Black));
                }
                Line::from(vec![
                    Span::styled(lead, dim),
                    Span::styled(format!("{mark} "), mark_style),
                    Span::styled(number, dim),
                    Span::styled(title, title_style),
                    Span::styled(times, dim),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(if rows.is_empty() { vec![Line::styled(" nothing is recorded for this session yet", dim)] } else { lines }).block(steps_block), steps);

        // The step under the cursor, in full.
        let detail_block = UiBlock::bordered().border_style(dim);
        let room = detail_block.inner(detail);
        let text_w = room.width.saturating_sub(2) as usize;
        let laid = {
            let mut cache = view.detail.borrow_mut();
            let fresh = !matches!(&*cache, Some((id, width, version, _)) if *id == view.sel && *width == text_w && *version == view.version);
            if fresh {
                let lines = rows.get(at).map(|r| trace::detail(r, &view.spans, &self.store, now, text_w)).unwrap_or_default();
                *cache = Some((view.sel, text_w, view.version, lines));
            }
            cache.as_ref().map(|c| c.3.clone()).unwrap_or_default()
        };
        let scroll = view.scroll.min(laid.len().saturating_sub(room.height as usize));
        let more = laid.len().saturating_sub(scroll + room.height as usize);
        let detail_block = detail_block
            .title(format!(" {} ", rows.get(at).map(|r| first_line(&r.title, text_w.saturating_sub(4))).unwrap_or_default()))
            .title_bottom(if more > 0 { format!(" {more} more lines · pgdn ") } else { String::new() });
        let shown: Vec<Line> = laid
            .iter()
            .skip(scroll)
            .take(room.height as usize)
            .map(|(tone, text)| {
                let style = match tone {
                    trace::Tone::Head => accent.add_modifier(Modifier::BOLD),
                    trace::Tone::Label => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    trace::Tone::Dim => dim,
                    trace::Tone::Bad => Style::new().fg(Color::Red),
                    trace::Tone::Text => Style::new(),
                };
                Line::styled(format!(" {text}"), style)
            })
            .collect();
        f.render_widget(Paragraph::new(shown).block(detail_block), detail);

        // Where the time went.
        let parts = trace::spent(&view.spans, now);
        let total: i64 = parts.iter().map(|p| p.1).sum();
        let colours = [Color::LightBlue, Color::Green, Color::Yellow, Color::Red];
        let mut line = vec![Span::raw(" ")];
        if total > 0 {
            let bar = (strip.width as usize / 4).clamp(8, 40);
            for (i, (_, ms)) in parts.iter().enumerate().filter(|(_, p)| p.1 > 0) {
                let cells = ((*ms as f64 / total as f64) * bar as f64).round().max(1.0) as usize;
                line.push(Span::styled("█".repeat(cells), Style::new().fg(colours[i])));
            }
            for (i, (name, ms)) in parts.iter().enumerate().filter(|(_, p)| p.1 > 0) {
                line.push(Span::styled("   ■ ", Style::new().fg(colours[i])));
                line.push(Span::raw(format!("{name} {} ", crate::telemetry::fmt_ms(*ms))));
                line.push(Span::styled(format!("{}%", (*ms * 100 + total / 2) / total), dim));
            }
        } else {
            line.push(Span::styled("nothing timed yet", dim));
        }
        f.render_widget(Paragraph::new(Line::from(line)).block(UiBlock::bordered().border_style(dim).title(" where the time went ")), strip);
    }

    fn draw_help(&self, f: &mut Frame, area: Rect, view: &help::Help) {
        let w = area.width.saturating_sub(6).clamp(20, 110).min(area.width);
        let h = area.height.saturating_sub(4).max(5).min(area.height);
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let hint = match (view.typing, view.find.is_empty()) {
            (true, _) => format!(" find: {}▏ · enter done · esc clear ", view.find),
            (false, false) => format!(" find: {} · / new search · ↑↓ scroll · esc close ", view.find),
            (false, true) => " / search · ↑↓ scroll · esc close ".to_string(),
        };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(" help ")
            .title_bottom(format!(" {hint} "))
            .padding(ratatui::widgets::Padding::new(1, 1, 1, 1));
        let inner = block.inner(rect);
        let content_w = inner.width.saturating_sub(1) as usize;
        let rendered = help::render(&self.keys, &view.find, content_w);
        let total = rendered.len();
        let room = inner.height as usize;
        let offset = view.scroll.min(total.saturating_sub(room));
        let shown: Vec<Line> = rendered.into_iter().skip(offset).take(room).collect();
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(shown).block(block), rect);
    }

    /// The settings scroll above, and what is known of the one selected stays below them.
    fn draw_config(&self, f: &mut Frame, area: Rect, view: &settings::ConfigView) {
        let w = area.width.saturating_sub(6).clamp(20, 110).min(area.width);
        let h = area.height.saturating_sub(4).max(5).min(area.height);
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(format!(" {} ", view.title()))
            .title_bottom(format!(" {} ", view.hint()))
            .padding(ratatui::widgets::Padding::new(1, 1, 1, 1));
        let inner = block.inner(rect);
        let width = inner.width as usize;
        let clip = |text: &str, room: usize| -> String {
            if text.chars().count() > room {
                format!("{}…", text.chars().take(room.saturating_sub(1)).collect::<String>())
            } else {
                text.to_string()
            }
        };
        let rows = view.lines();
        let about = view.about();
        // The rows keep at least a few lines; what is said about the selected one gets the rest.
        let total = inner.height as usize;
        let about_room = about.len().min(total.saturating_sub(4));
        let room = total.saturating_sub(about_room + 1).max(1);
        let offset = view.sel.saturating_sub(room.saturating_sub(1));
        let mut shown: Vec<Line> = rows
            .iter()
            .enumerate()
            .skip(offset)
            .take(room)
            .map(|(i, l)| {
                let text = clip(l, width.saturating_sub(1));
                if i == view.sel {
                    Line::styled(format!("{text:<width$}"), Style::new().bg(Color::LightBlue).fg(Color::Black))
                } else if l.starts_with('*') {
                    Line::styled(text, Style::new().fg(Color::Yellow))
                } else {
                    Line::raw(text)
                }
            })
            .collect();
        if rows.is_empty() {
            shown.push(Line::styled("no setting matches", Style::new().fg(Color::DarkGray)));
        }
        while shown.len() < room {
            shown.push(Line::raw(""));
        }
        shown.push(Line::raw(""));
        for (n, line) in about.iter().take(about_room).enumerate() {
            let text = clip(line, width);
            shown.push(if n == 0 {
                Line::styled(text, Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD))
            } else {
                Line::styled(text, Style::new().fg(Color::DarkGray))
            });
        }
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(shown).block(block), rect);
    }

    /// The /kubenodes window: the cluster's shape at the top, then the nodes
    /// as boxes, or one node opened onto its pods; scrolled when there is
    /// more than the window holds.
    fn draw_k8s(&mut self, f: &mut Frame, area: Rect) {
        // Node boxes run wide: this window is wider than most, but still
        // leaves the conversation a margin. The boxes are laid out for the
        // width they will be drawn at, so the view knows how many fit: two
        // scoped borrows, the second of the plain lines the first left ready.
        let w = area.width.saturating_sub(6).clamp(20, 160).min(area.width);
        let h = area.height.saturating_sub(4).max(5).min(area.height);
        let (title, lines, hits, scrolled) = {
            let Overlay::K8s(view) = &mut self.overlay else { unreachable!("only called for the k8s window") };
            // Inside the border and the padding, less the column the text
            // starts in.
            view.width = w.saturating_sub(5) as usize;
            // Inside the border and the padding.
            view.room = (h as usize).saturating_sub(4).max(1);
            let lines = view.lines();
            (view.title(), lines, view.box_hits(), view.scrolled())
        };
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let hint = {
            let Overlay::K8s(view) = &self.overlay else { unreachable!() };
            view.hint()
        };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(format!(" {title} "))
            .padding(ratatui::widgets::Padding::new(1, 1, 1, 1));
        let inner = block.inner(rect);
        let room = inner.height as usize;
        let offset = scrolled.min(lines.len().saturating_sub(room));
        let below = lines.len().saturating_sub(offset + room);
        let title_bottom = if below > 0 { format!(" {below} more below · {hint} ") } else { format!(" {hint} ") };
        let block = block.title_bottom(title_bottom);
        let wide = inner.width.saturating_sub(1) as usize;
        let clip = |text: &str| -> String {
            if text.chars().count() > wide {
                format!("{}…", text.chars().take(wide.saturating_sub(1)).collect::<String>())
            } else {
                text.to_string()
            }
        };
        // Each node box's rows on screen, for a click on a box to open it.
        // (No hits while a node is open: a click then does nothing, esc goes
        // back to the boxes.)
        // The drawn text starts one column inside the window.
        let x0 = inner.x + 1;
        let right = inner.x + inner.width;
        self.k8s_hits = hits
            .into_iter()
            .flat_map(|h| {
                let from = (x0 + h.columns.start as u16).min(right);
                let until = (x0 + h.columns.end as u16).min(right);
                (h.lines.start.max(offset)..h.lines.end.min(offset + room)).map(move |l| (inner.y + (l - offset) as u16, from, until, h.at))
            })
            .collect();
        let shown: Vec<Line> = lines
            .iter()
            .skip(offset)
            .take(room)
            .map(|runs| {
                if runs.is_empty() {
                    return Line::raw(" ");
                }
                Line::from(
                    runs.iter()
                        .enumerate()
                        .map(|(i, (tone, l))| {
                            // The drawn text starts one column inside the window.
                            let text = if i == 0 { format!(" {l}") } else { l.clone() };
                            let text = clip(&text);
                            Span::styled(text, k8s_style(*tone))
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(shown).block(block), rect);
    }

    fn draw_overlay(&mut self, f: &mut Frame, area: Rect) {
        if let Overlay::Themes { sel, before } = &self.overlay {
            return self.draw_themes(f, area, *sel, before);
        }
        if matches!(self.overlay, Overlay::Trace) {
            return self.draw_trace(f, area);
        }
        if let Overlay::Help(view) = &self.overlay {
            return self.draw_help(f, area, view);
        }
        if let Overlay::Config(view) = &self.overlay {
            return self.draw_config(f, area, view);
        }
        if matches!(self.overlay, Overlay::K8s(_)) {
            return self.draw_k8s(f, area);
        }
        if matches!(self.overlay, Overlay::Kube { .. }) {
            return self.draw_kube(f, area);
        }
        if matches!(self.overlay, Overlay::Doctor { .. }) {
            return self.draw_doctor(f, area);
        }
        let (title, lines, sel, hint): (String, Vec<String>, Option<usize>, &str) = match &self.overlay {
            Overlay::None | Overlay::Themes { .. } | Overlay::Trace | Overlay::Help(_) | Overlay::Config(_) | Overlay::K8s(_) | Overlay::Kube { .. } | Overlay::Doctor { .. } => return,
            Overlay::Budget { sel, .. } => (
                "this goal has no finish line: how long may it work?".into(),
                BUDGETS.iter().map(|(shown, _)| shown.to_string()).collect(),
                Some(*sel),
                "↑↓ enter · esc leave it as it is · /budget to come back",
            ),
            Overlay::Sessions { list, sel } => (
                "sessions".into(),
                list.iter()
                    .map(|s| {
                        format!(
                            "{}  {:<11} {:>4}  {}  {}",
                            s.id,
                            s.run_state,
                            fmt_age(s.updated_at),
                            first_line(if s.title.is_empty() { "(untitled)" } else { &s.title }, 50),
                            if s.kind == "goal" { "[goal]" } else { "" }
                        )
                    })
                    .collect(),
                Some(*sel),
                "enter open · esc close",
            ),
            Overlay::Goals { list, sel } => (
                "goals".into(),
                list.iter()
                    .map(|g| format!("{}  {:<9} turn {:<4} {}", g.id, g.status, g.iterations, first_line(&g.objective, 60)))
                    .collect(),
                Some(*sel),
                "enter open · n new · p pause/resume · x cancel · esc close",
            ),
            Overlay::Agents { sel } => {
                let clock = now();
                let agents = self.my_agents();
                let name_w = agents.iter().map(|a| a.name.chars().count()).max().unwrap_or(4).clamp(4, 18);
                (
                    "subagents".into(),
                    agents
                        .iter()
                        .map(|a| {
                            let (mark, _) = agent_mark(&a.state, self.spin);
                            let time = if a.state == "queued" { "-".to_string() } else { fmt_duration(a.elapsed(clock)) };
                            format!(
                                "{mark} {:<name_w$}  {:<11} {time:>7}  {:>3} {:<5}  {:>6}  {}",
                                first_line(&a.name, name_w),
                                a.state,
                                a.calls,
                                if a.calls == 1 { "call" } else { "calls" },
                                fmt_tokens(a.tokens),
                                agent_label(a)
                            )
                        })
                        .collect(),
                    Some((*sel).min(agents.len().saturating_sub(1))),
                    "enter open · esc close",
                )
            }
            Overlay::Models(p) => {
                let (lines, sel) = p.lines();
                (p.title(), lines, sel, "type to filter · enter select · tab session/new sessions/subagents · esc")
            }
            Overlay::Vault(view) => (view.title(), view.lines(), Some(view.sel), view.hint()),
            Overlay::Mcp(view) => (view.title(), view.lines(), Some(view.sel), view.hint()),
            Overlay::Ssh(view) => (view.title(), view.lines(), view.at(), view.hint()),
            Overlay::Pack(view) => (view.title(), view.lines(), view.sel(), view.hint()),
            Overlay::Packs(view) => (view.title(), view.lines(), view.at(), view.hint()),
            Overlay::Providers { data, sel } => (
                "providers".into(),
                data.provider_lines(),
                Some((*sel).min(data.all.len().saturating_sub(1))),
                "enter show its models · esc close · add one with `narsil setup`",
            ),
            // The lines of a text window are as many as a file has: they stay where they are.
            Overlay::Text { title, .. } if self.logs.is_some() => (
                title.clone(),
                Vec::new(),
                None,
                "e errors · w warnings · i info · a all · s this session/all · / find · c clear · l wrap · f follow · esc",
            ),
            Overlay::Text { title, .. } if self.file_view.is_some_and(|v| v.anchor.is_some()) => {
                (title.clone(), Vec::new(), None, "↑↓/jk · gg/G · ctrl+d/u · enter go to it · esc close")
            }
            Overlay::Text { title, lines, .. } if lines.iter().filter(|l| l.starts_with(COMMAND_ROW)).count() > 1 => (title.clone(), Vec::new(), None, "1, 2 copy a command · ↑↓/jk · esc close"),
            Overlay::Text { title, lines, .. } if lines.iter().any(|l| l.starts_with(COMMAND_ROW)) => (title.clone(), Vec::new(), None, "c copies the command · ↑↓/jk · esc close"),
            Overlay::Text { title, .. } => (title.clone(), Vec::new(), None, "↑↓/jk · gg/G · ctrl+d/u · esc close"),
        };
        let lines: &[String] = match &self.overlay {
            Overlay::Text { lines, .. } => lines,
            _ => &lines,
        };
        let logs = self.showing_logs();
        let file = self.file_view.filter(|_| matches!(self.overlay, Overlay::Text { .. }));
        // Log lines are long: the log gets the width of the window.
        let widest = if logs { 400 } else { 110 };
        let w = area.width.saturating_sub(6).clamp(20, widest).min(area.width);
        // Room around the text: a line clear above and below it, where the window is not the log.
        let pad = if logs { 0 } else { 1 };
        // Cut to the screen first: a file can have more lines than a height can count.
        let h = (lines.len().min(area.height as usize) as u16).saturating_add(2 + 2 * pad).min(area.height.saturating_sub(4)).max(5).min(area.height);
        let rect = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
        let body = h.saturating_sub(2 + 2 * pad) as usize;
        if matches!(self.overlay, Overlay::Text { .. }) {
            self.text_body = body;
        }
        let below = match &self.overlay {
            Overlay::Text { scroll, .. } => lines.len().saturating_sub((*scroll).min(lines.len().saturating_sub(body)) + body),
            _ => 0,
        };
        let hint = if below > 0 && !logs { format!("{below} more below · {hint}") } else { hint.to_string() };
        let block = UiBlock::bordered()
            .border_style(Style::new().fg(Color::LightBlue))
            .title(format!(" {title} "))
            .title_bottom(format!(" {hint} "))
            .padding(ratatui::widgets::Padding::new(pad, pad, pad, pad));
        let inner = block.inner(rect);
        let room = inner.height as usize;
        let offset = match (&self.overlay, sel) {
            (_, Some(sel)) => sel.saturating_sub(room.saturating_sub(1)),
            (Overlay::Text { scroll, .. }, _) => (*scroll).min(lines.len().saturating_sub(room)),
            // What a job says is followed to its end.
            (Overlay::Packs(_), None) => lines.len().saturating_sub(room),
            _ => 0,
        };
        let shown: Vec<Line> = lines
            .iter()
            .enumerate()
            .skip(offset)
            .take(room)
            .map(|(i, l)| {
                // Clip without trimming: indentation is part of the layout here.
                let room = inner.width.saturating_sub(2) as usize;
                // A tab would not be drawn at all.
                let mut text = l.replace('\t', "    ");
                if text.chars().count() > room {
                    text = format!("{}…", text.chars().take(room.saturating_sub(1)).collect::<String>());
                }
                if Some(i) == sel {
                    Line::styled(format!(" {text:<w$}", w = inner.width.saturating_sub(1) as usize), Style::new().bg(Color::LightBlue).fg(Color::Black))
                } else if logs {
                    // Each part in its own colour: when, how serious, whose, what happened, and the
                    // values recorded with it. A line that continues another is read at that line's level.
                    let level = lines[..i]
                        .iter()
                        .rev()
                        .find(|l| l.starts_with(|c: char| c.is_ascii_digit()))
                        .map(|l| crate::telemetry::log_parts(l, 1).1)
                        .unwrap_or(1);
                    let (parts, _) = crate::telemetry::log_parts(&text, level);
                    let mut spans = vec![Span::raw(" ")];
                    spans.extend(parts.into_iter().map(|(part, piece)| Span::styled(piece, log_style(part))));
                    Line::from(spans)
                } else if let Some(view) = file {
                    // What was put in and taken out, as a diff is read; each step and heading stands out.
                    // In the file itself only the first column says so: a list's own `-` took nothing out.
                    let mark = if i < view.starts { l.trim_start() } else { l.as_str() };
                    let style = match mark.chars().next() {
                        Some('+') => Style::new().fg(Color::Green),
                        Some('-') => Style::new().fg(Color::Red),
                        Some('@') => Style::new().fg(Color::Cyan),
                        _ if l.starts_with(|c: char| c.is_ascii_digit()) || l == files::UNCOMMITTED => Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD),
                        _ => Style::new(),
                    };
                    Line::styled(format!(" {text}"), style)
                } else if l.starts_with(COMMAND_ROW) {
                    // The key that copies it, then the command, whole where there is room for it.
                    let several = lines.iter().filter(|l| l.starts_with(COMMAND_ROW)).count() > 1;
                    let key = if several { (lines[..i].iter().filter(|l| l.starts_with(COMMAND_ROW)).count() + 1).to_string() } else { "c".to_string() };
                    let loud = Style::new().fg(Color::Black).bg(Color::LightYellow).add_modifier(Modifier::BOLD);
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(format!(" {key} copy "), loud),
                        Span::raw(" "),
                        Span::styled(text.trim_start_matches(COMMAND_ROW).to_string(), Style::new().fg(Color::LightYellow).add_modifier(Modifier::BOLD)),
                    ])
                } else if let Some(row) = text.strip_prefix(QR_ROW) {
                    Line::from(vec![Span::raw(" "), Span::styled(row.to_string(), Style::new().fg(Color::Rgb(0, 0, 0)).bg(Color::Rgb(255, 255, 255)))])
                } else if let Some(heading) = text.strip_prefix("# ") {
                    // A heading: what the lines under it are about.
                    Line::styled(format!(" {}", heading.to_uppercase()), Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD))
                } else if let Some(quiet) = text.strip_prefix("~ ") {
                    // The names of columns, and notes: there to be read once.
                    Line::styled(format!(" {quiet}"), Style::new().fg(Color::DarkGray))
                } else {
                    Line::raw(format!(" {text}"))
                }
            })
            .collect();
        f.render_widget(Clear, rect);
        f.render_widget(Paragraph::new(shown).block(block), rect);
    }
}

/// How a run of the /kubenodes window, or its strip, is drawn.
fn k8s_style(tone: k8sview::Tone) -> Style {
    match tone {
        k8sview::Tone::Quiet => Style::new().fg(Color::LightBlue).add_modifier(Modifier::BOLD),
        // A node that is not ready: its work is not to be trusted.
        k8sview::Tone::Down => Style::new().fg(Color::Yellow),
        // What is over or empty: a finished pod, a bar's track, an idle GPU.
        k8sview::Tone::Dim => Style::new().fg(Color::DarkGray),
        // Fill of a bar, or a GPU by how busy: cyan, green, amber, red.
        k8sview::Tone::Cool => Style::new().fg(Color::Cyan),
        k8sview::Tone::Low => Style::new().fg(Color::Green),
        k8sview::Tone::Mid => Style::new().fg(Color::Yellow),
        k8sview::Tone::High => Style::new().fg(Color::Red),
        k8sview::Tone::Plain | k8sview::Tone::Ready => Style::new(),
    }
}

/// A heading as a rule across the width: `── cluster ─────`.
fn fit_rule(name: &str, w: usize) -> String {
    let lead = format!("── {name} ");
    let n = lead.chars().count();
    format!("{lead}{}", "─".repeat(w.saturating_sub(n)))
}

/// Whether there is a kubeconfig to read: one `KUBECONFIG` names that
/// exists, or `~/.kube/config`. Checked once; a kubeconfig made while narsil
/// runs shows the strip after a restart, or at once with `[tui] cluster = "on"`.
/// Whether a key is a character on its own, with no ctrl or alt held: one that would be typed.
fn plain_key(key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_)) && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn kubeconfig_exists() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| match std::env::var_os("KUBECONFIG") {
        Some(v) if !v.is_empty() => std::env::split_paths(&v).any(|p| p.is_file()),
        _ => crate::util::home().join(".kube").join("config").is_file(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeysConfig;
    use crate::work::HiddenObjective;

    fn labels(names: &[&str]) -> Vec<(String, Style)> {
        names.iter().map(|n| (n.to_string(), Style::new())).collect()
    }

    #[test]
    fn tab_bar_clicks_land_on_tabs_and_the_plus() {
        // " 1 a " is 5 columns, then "│"; " 2 bb " is 6, then "│"; then " + ".
        let (spans, regions) = lay_bar(labels(&[" 1 a ", " 2 bb "]), true, " hint".into(), 0, 80);
        assert_eq!(regions, vec![(0, 5, BarHit::Tab(0)), (6, 12, BarHit::Tab(1)), (13, 16, BarHit::New)]);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, " 1 a │ 2 bb │ + │ hint");
        assert_eq!(bar_hit(&regions, 0), Some(BarHit::Tab(0)));
        assert_eq!(bar_hit(&regions, 4), Some(BarHit::Tab(0)));
        assert_eq!(bar_hit(&regions, 5), None, "the separator does nothing");
        assert_eq!(bar_hit(&regions, 11), Some(BarHit::Tab(1)));
        assert_eq!(bar_hit(&regions, 14), Some(BarHit::New));
        assert_eq!(bar_hit(&regions, 20), None, "the hint does nothing");
    }

    #[test]
    fn right_click_on_a_tab_asks_to_close_it_and_left_click_goes_to_it() {
        assert_eq!(bar_press(BarHit::Tab(2), MouseButton::Left), Some(BarPress::Go(2)));
        assert_eq!(bar_press(BarHit::Tab(2), MouseButton::Right), Some(BarPress::Close(2)));
        assert_eq!(bar_press(BarHit::New, MouseButton::Left), Some(BarPress::New));
        assert_eq!(bar_press(BarHit::New, MouseButton::Right), None, "the + only opens a tab");
        assert_eq!(bar_press(BarHit::Tab(0), MouseButton::Middle), None);
    }

    #[test]
    fn the_close_window_has_its_buttons_inside_it() {
        let area = Rect { x: 0, y: 0, width: 100, height: 30 };
        let text = vec!["Close tab 2, some work?".to_string(), "Its session stays in the daemon: /resume abc reopens it.".to_string()];
        let (window, close, keep) = lay_closing(area, &text);
        assert!(window.width <= 64 && window.x > 0 && window.y > 0, "{window:?}");
        // Two lines of text, borders, a blank row and the buttons.
        assert_eq!(window.height, 6);
        assert_eq!((close.y, keep.y), (window.y + 4, window.y + 4), "the buttons sit on the last row inside the border");
        assert_eq!((close.width, keep.width), (CLOSE_BUTTON.len() as u16, KEEP_BUTTON.len() as u16));
        assert!(close.right() < keep.x, "close comes before keep, with room between");
        assert!(window.contains(Position { x: close.x, y: close.y }) && window.contains(Position { x: keep.right() - 1, y: keep.y }));
        // A window narrower than the box still keeps it on screen.
        let small = Rect { x: 0, y: 0, width: 20, height: 5 };
        let (window, close, keep) = lay_closing(small, &text);
        assert!(window.right() <= 20 && window.bottom() <= 5, "{window:?}");
        assert!(close.right() <= window.right() && keep.right() <= window.right());
    }

    #[test]
    fn tab_bar_regions_are_clipped_to_the_window() {
        // Starting at column 2 of a 10-column bar: the first tab is cut at 12, the "+" is off screen.
        let (_, regions) = lay_bar(labels(&[" 1 abcdefgh "]), true, String::new(), 2, 10);
        assert_eq!(regions, vec![(2, 12, BarHit::Tab(0))]);
        // Without the mouse there is no "+".
        let (spans, regions) = lay_bar(labels(&[" 1 a "]), false, String::new(), 0, 80);
        assert_eq!(regions, vec![(0, 5, BarHit::Tab(0))]);
        assert!(!spans.iter().any(|s| s.content.contains('+')));
    }

    /// A goal as the panel names a work tree by.
    fn goal(id: &str, objective: &str) -> Goal {
        Goal {
            id: id.into(),
            objective: objective.into(),
            cwd: String::new(),
            model: String::new(),
            status: String::new(),
            note: String::new(),
            session_id: None,
            iterations: 0,
            created_at: 0,
            updated_at: 0,
            done_when: String::new(),
            resumed_at: 0,
            limit_until: 0,
            limit_turn: 0,
        }
    }

    /// A work item with just the fields the tree tests care about.
    fn item(id: &str, title: &str, status: &str) -> WorkItem {
        WorkItem { id: id.into(), title: title.into(), status: status.into(), ..Default::default() }
    }

    /// An `App` holding `work` and `goals`, isolated in a temp dir, with an unconnected
    /// `Conn` — enough for the pure-display methods these tests exercise.
    fn app(work: Vec<WorkItem>, goals: Vec<Goal>) -> App {
        let dir = std::env::temp_dir().join(format!("narsil-tui-{}-{}", std::process::id(), crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        let (bg_tx, _bg_rx) = mpsc::unbounded_channel();
        let mut app = App::new(
            paths,
            Config::default(),
            Store::open_memory().unwrap(),
            "/home/me/Code/personal-site".into(),
            Conn::dummy(),
            bg_tx,
            Arc::new(KeyMap::from_config(&KeysConfig::default())),
        );
        app.work = Overview { items: work };
        app.goals = goals;
        app.quick_slide = Duration::ZERO;
        app
    }

    #[test]
    fn a_k8s_node_box_is_clicked_to_the_cursor_then_open() {
        use k8sview::{Cluster, Metrics, Node};
        let node = |name: &str| Node {
            name: name.into(),
            cpus: "8".into(),
            memory: "32Gi".into(),
            cpu_alloc: 8.0,
            memory_alloc: 32 * 1024 * 1024,
            ready: true,
            pods: Some(vec![]),
            ..Default::default()
        };
        let mut a = app(vec![], vec![]);
        let mut view = k8sview::K8sView::new();
        view.set(Cluster { nodes: vec![node("a"), node("b")], metrics: Metrics::Yes, ..Default::default() });
        a.overlay = Overlay::K8s(view);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 30)).unwrap();
        term.draw(|f| a.draw_overlay(f, f.area())).unwrap();
        // Two boxes side by side: the click is told apart by its column.
        let &(row, from, until, _) = a.k8s_hits.iter().find(|h| h.3 == 1).expect("box b is on screen");
        let screen = term.backend().buffer().clone();
        let cells: String = (from..until).map(|x| screen[(x, row)].symbol().to_string()).collect();
        assert!(cells.starts_with("┌─ b"), "the hit cells are box b's frame: {cells:?}");
        a.click(from + 3, row);
        let Overlay::K8s(v) = &a.overlay else { panic!() };
        assert!(!v.is_open() && v.sel == 1, "a first click moves the cursor to b");
        a.click(from - 1, row);
        let Overlay::K8s(v) = &a.overlay else { panic!() };
        assert!(!v.is_open() && v.sel == 1, "a click between the boxes is on neither");
        a.click(from + 3, row);
        let Overlay::K8s(v) = &a.overlay else { panic!() };
        assert_eq!(v.page(), Some(&k8sview::Page::Node("b".into())), "a second opens it");
    }

    #[test]
    fn the_cluster_strip_sits_in_the_side_panel_and_pops_out_on_a_click() {
        use k8sview::{Accelerators, Cluster, GpuStat, GpuStats, Metrics, Node};
        let mut a = app(vec![], vec![]);
        a.cfg.tui.cluster = "on".into();
        let mut node = Node { name: "gpu-a".into(), ready: true, pods: Some(vec![]), ..Default::default() };
        node.accelerators = Accelerators { kinds: [("nvidia.com/gpu".to_string(), "2".to_string())].into() };
        node.in_use = Accelerators { kinds: [("nvidia.com/gpu".to_string(), "1".to_string())].into() };
        node.gpus = GpuStats::Found(vec![GpuStat { index: "0".into(), util: Some(95.0), ..Default::default() }, GpuStat { index: "1".into(), util: Some(0.0), ..Default::default() }]);
        let mut view = k8sview::K8sView::new();
        view.set(Cluster { nodes: vec![node], metrics: Metrics::Yes, ..Default::default() });
        a.k8s_strip = Some(view);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 30)).unwrap();
        term.draw(|f| a.draw_panel(f, f.area())).unwrap();
        let at = a.k8s_strip_at.expect("the strip is drawn");
        let screen = term.backend().buffer().clone();
        let row = |y: u16| (0..40).map(|x| screen[(x, y)].symbol().to_string()).collect::<String>();
        let rows: Vec<String> = (at.y..at.y + at.height).map(row).collect();
        assert!(rows[0].contains("── cluster"), "{rows:?}");
        assert!(rows[1].contains("1 of 2 GPUs held · busy 48%"), "{rows:?}");
        let gpu_line = (at.y..at.y + at.height).find(|y| row(*y).contains("gpu-a")).expect("the node's line");
        let cell = (0..40).find(|x| screen[(*x, gpu_line)].symbol() == "█" && screen[(*x, gpu_line)].fg == Color::Red).expect("a busy GPU's cell, red");
        assert_eq!(screen[(cell, gpu_line)].fg, Color::Red, "coloured by how busy");
        // A click on it opens the window, with the cluster already read.
        a.click(at.x + 2, at.y + 1);
        let Overlay::K8s(v) = &a.overlay else { panic!("the window opened") };
        assert!(v.cluster.is_some() && a.k8s_strip.is_none());
        a.close_k8s();
        assert!(matches!(a.overlay, Overlay::None) && a.k8s_strip.as_ref().is_some_and(|v| v.cluster.is_some()), "back to the strip, still read");
        a.cfg.tui.cluster = "off".into();
        a.poll_k8s();
        assert!(a.k8s_strip.is_none(), "off takes it away");
    }

    #[tokio::test]
    async fn a_cluster_with_no_config_to_infer_hides_the_strip_and_stays_hidden() {
        let mut a = app(vec![], vec![]);
        a.cfg.tui.cluster = "on".into();
        a.k8s_strip = Some(k8sview::K8sView::new());
        a.on_background(Bg::K8s(Err(crate::k8s::ReadError::NoConfig))).await;
        assert!(a.k8s_strip.is_none(), "no config to infer: the strip drops");
        assert!(a.k8s_no_config, "and the missing config is remembered");
        assert!(!a.strip_wanted(), "so the strip is not wanted again");
        a.poll_k8s();
        assert!(a.k8s_strip.is_none(), "and the next poll does not rebuild it");
    }

    #[tokio::test]
    async fn the_packs_window_opens_from_its_command_and_the_super_bar() {
        assert!(complete::builtin("/packs"), "so a pack may not take the name");
        let key = |code: KeyCode| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        assert!(quick::sections().iter().any(|s| s.name == "System" && s.commands.contains(&"/packs")));
        let mut a = app(vec![], vec![]);
        a.command("/packs").await;
        let Overlay::Packs(view) = &mut a.overlay else { panic!("the window is open") };
        assert_eq!(view.title(), "packs");
        // What a job says reaches the window that is on that job, and no other.
        let (run, _answers) = view.start(&packs::Job::Update(None));
        a.on_background(Bg::Packs(run + 1, packs::Said::Line("another job's".into()))).await;
        a.on_background(Bg::Packs(run, packs::Said::Line("acme: up to date".into()))).await;
        let Overlay::Packs(view) = &a.overlay else { panic!() };
        assert_eq!(view.lines(), vec!["acme: up to date", "~ …"]);
        // Esc does not close it while the job is under way, and does once it is over.
        a.on_term(key(KeyCode::Esc)).await;
        assert!(matches!(a.overlay, Overlay::Packs(_)));
        a.on_background(Bg::Packs(run, packs::Said::Done(Ok(())))).await;
        a.on_term(key(KeyCode::Esc)).await;
        assert!(matches!(a.overlay, Overlay::None));
    }

    #[tokio::test]
    async fn a_pack_typed_into_the_window_is_added_off_the_screen() {
        let key = |code: KeyCode| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut a = app(vec![], vec![]);
        a.command("/packs").await;
        a.on_term(key(KeyCode::Enter)).await;
        for c in "/nowhere/at-all".chars() {
            a.on_term(key(KeyCode::Char(c))).await;
        }
        a.on_term(key(KeyCode::Enter)).await;
        let Overlay::Packs(view) = &a.overlay else { panic!() };
        assert_eq!(view.title(), "packs · adding /nowhere/at-all");
        assert_eq!(view.hint(), "working…");
    }

    #[tokio::test]
    async fn a_cluster_read_failure_that_is_not_no_config_still_shows_in_the_strip() {
        let mut a = app(vec![], vec![]);
        a.cfg.tui.cluster = "on".into();
        a.k8s_strip = Some(k8sview::K8sView::new());
        a.on_background(Bg::K8s(Err(crate::k8s::ReadError::Other(anyhow::anyhow!("the cluster is away"))))).await;
        assert_eq!(a.k8s_strip.as_ref().expect("the strip stays").said, "the cluster is away");
        assert!(!a.k8s_no_config, "only a missing config hides the strip");
    }

    #[tokio::test]
    async fn a_successful_cluster_read_clears_the_no_config_memory() {
        let mut a = app(vec![], vec![]);
        a.cfg.tui.cluster = "on".into();
        a.k8s_no_config = true;
        a.k8s_strip = Some(k8sview::K8sView::new());
        a.on_background(Bg::K8s(Ok(k8sview::Cluster { nodes: vec![], ..Default::default() }))).await;
        assert!(!a.k8s_no_config, "a cluster read shows there is a config after all");
        assert!(a.k8s_strip.as_ref().is_some_and(|v| v.cluster.is_some()));
    }

    #[tokio::test]
    async fn the_quick_bar_follows_the_mouse_and_a_click_picks() {
        use crossterm::event::MouseEvent;
        let mouse = |kind, column, row| TermEvent::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let about = |app: &App| app.quick.as_ref().unwrap().about();
        let mut app = app(Vec::new(), Vec::new());
        app.quick_at = Rect::new(0, 10, 60, 2);

        // It opens with nothing lit, wherever the mouse was left; moving the mouse lights a command.
        app.on_term(mouse(MouseEventKind::Moved, 59, 3)).await;
        app.open_quick();
        assert_eq!(about(&app), None);
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_none() && app.input.is_empty(), "enter with nothing lit runs nothing");
        app.open_quick();
        app.on_term(mouse(MouseEventKind::Moved, 59, 3)).await;
        assert!(about(&app).unwrap().starts_with("/back "), "any row: only left and right count");
        // A click on the bar picks: a command that has to be told something waits in the input.
        app.on_term(mouse(MouseEventKind::Down(MouseButton::Left), 0, 10)).await;
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "/goal ");

        // A click off the bar, and esc, put it away and do nothing else.
        app.input.clear();
        app.open_quick();
        app.on_term(mouse(MouseEventKind::Down(MouseButton::Left), 0, 3)).await;
        assert!(app.quick.is_none() && app.input.is_empty());
        app.open_quick();
        app.on_term(key(KeyCode::Esc)).await;
        assert!(app.quick.is_none());

        // The arrows and enter work it from the keyboard.
        app.open_quick();
        app.on_term(key(KeyCode::Right)).await;
        app.on_term(key(KeyCode::Enter)).await;
        assert_eq!(app.input.text, "/goal ");

        // One that may be told something waits there too: there has to be somewhere to say it.
        app.input.clear();
        app.open_quick();
        for c in "mem".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        assert!(about(&app).unwrap().starts_with("/memory [query]"));
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_none() && matches!(app.overlay, Overlay::None));
        assert_eq!(app.input.text, "/memory ");
        for c in "alex".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        assert_eq!(app.input.text, "/memory alex", "and what is typed next is the query");
        // One that takes nothing runs.
        app.input.clear();
        app.open_quick();
        for c in "pan".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        let hidden = app.panel_hidden;
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.input.is_empty() && app.panel_hidden != hidden, "/panel ran");

        // Letters jump to the command they spell, and enter runs or fills as a click does.
        app.input.clear();
        app.open_quick();
        app.on_term(key(KeyCode::Char('r'))).await;
        assert!(about(&app).unwrap().starts_with("/resume "));
        app.on_term(key(KeyCode::Char('e'))).await;
        app.on_term(key(KeyCode::Char('m'))).await;
        assert!(about(&app).unwrap().starts_with("/remember "));
        app.on_term(key(KeyCode::Enter)).await;
        assert_eq!(app.input.text, "/remember ");

        // Other typing puts it away and is typed.
        app.input.clear();
        app.open_quick();
        app.on_term(key(KeyCode::Char('-'))).await;
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "-");

        // Not over a window that has the keys.
        app.input.clear();
        app.overlay = Overlay::Trace;
        app.open_quick();
        assert!(app.quick.is_none());
    }

    #[tokio::test]
    async fn a_tap_of_the_slash_calls_up_the_bar_and_types_nothing() {
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let slash = || TermEvent::Key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        let ctrl = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::CONTROL));
        let mut app = app(Vec::new(), Vec::new());
        app.quick_at = Rect::new(0, 10, 60, 2);

        // A tap of `/` on an empty input brings the bar up, and nothing is typed.
        app.on_term(slash()).await;
        assert!(app.quick.is_some() && app.input.is_empty());

        // Picked with the key still down: its repeats do not land in the input after the command.
        app.on_term(key(KeyCode::Char('g'))).await;
        app.on_term(key(KeyCode::Enter)).await;
        for _ in 0..6 {
            app.on_term(slash()).await;
        }
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "/goal ", "no slashes after it");

        // A second tap with the bar up puts the bar away and types the slash. Holding the key
        // down goes on repeating: esc with it still down, what it repeats is not typed.
        app.input.clear();
        app.slashes = quick::Slashes::default();
        app.on_term(slash()).await;
        assert!(app.quick.is_some() && app.input.is_empty());
        app.on_term(key(KeyCode::Esc)).await;
        for _ in 0..6 {
            app.on_term(slash()).await;
        }
        assert!(app.quick.is_none() && app.input.is_empty());

        // With text already in the input, a slash is a character like any other.
        app.slashes = quick::Slashes::default();
        for c in "a/".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        assert!(app.quick.is_none() && app.input.text == "a/");
        // So is one with ctrl or alt held: it is no command's tap, and no character either.
        app.input.clear();
        app.on_term(ctrl(KeyCode::Char('/'))).await;
        assert!(app.quick.is_none() && app.input.is_empty());
    }

    #[tokio::test]
    async fn a_command_typed_after_an_exclamation_mark_is_the_users_own_and_looks_it() {
        let mut app = app(Vec::new(), Vec::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        let rows = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<String> {
            let buf = term.backend().buffer();
            (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
        };
        assert!(app.is_shell("! ls") && app.is_shell("!ls -la") && !app.is_shell("ls") && !app.is_shell("/ssh"));
        // A scripted model is told what to do with the same mark, and keeps its own words.
        let scripted = app.cfg.providers.get(app.cfg.model.default.split('/').next().unwrap()).is_some_and(|p| p.kind == "mock");
        assert_eq!(app.is_shell("!say hello"), !scripted);

        // Typed: the frame of the input says what enter will do and where, and the tab is the shell's.
        app.input.set("! ls -la".to_string());
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        let input = drawn.iter().position(|r| r.contains("! shell command")).expect("the frame says it is a shell command");
        assert!(drawn[input].contains("enter runs it here, in ") && drawn[input].ends_with("shell ─┐"), "{:?}", drawn[input]);
        let mark = &term.backend().buffer()[(2, input as u16 + 1)];
        assert_eq!((mark.symbol(), mark.bg), ("!", render::SHELL), "the mark stands out from the command");
        assert!(app.busy(), "so the tab's chevrons march");

        // On a host it says which, in the host's colour.
        app.cwd = "forge:/srv/app".to_string();
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(drawn[input].contains("enter runs it on forge, over ssh") && drawn[input].ends_with("shell ⇄ forge ─┐"), "{:?}", drawn[input]);
        assert_eq!(term.backend().buffer()[(0, input as u16)].fg, render::REMOTE);

        // Anything else typed, and the input is as it was.
        app.input.set("ls".to_string());
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert!(!rows(&term)[input].contains("shell"), "{:?}", rows(&term)[input]);

        // A command the daemon put in the transcript is drawn as one when the session is opened again.
        let note = crate::tools::shell::user_note("forge:/srv/app", "make test", "ok\n[exit code 2]");
        let stored: StoredMessage = serde_json::from_value(serde_json::json!({
            "id": 7, "session_id": "s", "role": "user", "kind": "note", "created_at": 0,
            "blocks": [{ "type": "text", "text": note }],
        }))
        .unwrap();
        app.push_message(&stored);
        match &app.entries.last().unwrap().item {
            Item::Shell { command, host, output, is_error, seen, .. } => {
                assert_eq!((command.as_str(), host.as_deref(), output.as_deref(), *is_error, *seen), ("make test", Some("forge"), Some("ok\n[exit code 2]"), true, true));
            }
            _ => panic!("the note is drawn as a command"),
        }
    }

    #[tokio::test]
    async fn the_quick_bar_is_a_drawer_that_slides_out_of_its_tab() {
        let mut app = app(Vec::new(), Vec::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 20)).unwrap();
        let rows = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<String> {
            let buf = term.backend().buffer();
            (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()).collect()
        };
        let col = |row: &str, what: &str| row.split(what).next().unwrap().chars().count() as u16;

        // Away, its tab is on the input's frame, saying how to call it up.
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        let input = drawn.iter().position(|r| r.contains("enter send")).unwrap();
        assert!(drawn[input].ends_with("◆ super · / ─┐"), "{:?}", drawn[input]);
        assert!(!drawn[input - 1].contains("/goal"));
        // A click on the tab calls it up.
        let tab = app.quick_tab;
        assert_eq!((tab.y, tab.x), (input as u16, col(&drawn[input], "◆") - 1));
        app.click(tab.x + 2, tab.y);
        assert!(app.quick.is_some());

        // Up, it stands on the input with a frame of its own, and the tab says it is on.
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(drawn[input].ends_with("◆ SUPER ─┐"), "{:?}", drawn[input]);
        assert!(drawn[input - 3].starts_with("╭ ◆ SUPER ") && drawn[input - 3].ends_with("esc ╮"), "{:?}", drawn[input - 3]);
        assert!(drawn[input - 3].contains("─ 1 Goal  2 Session  3 Model  4 Memory  5 View  6 Inspect  7 System ─"), "{:?}", drawn[input - 3]);
        assert!(drawn[input - 2].starts_with("│ /goal  /continue  /pause "), "{:?}", drawn[input - 2]);
        assert!(drawn[input - 2].ends_with('│'), "the section fits: nothing is out of sight: {:?}", drawn[input - 2]);
        assert!(drawn[input - 1].contains("↑↓ sections · ←→ commands"), "{:?}", drawn[input - 1]);
        assert!(drawn[input - 1].starts_with("│ move the mouse across, or type a letter"), "{:?}", drawn[input - 1]);
        assert_eq!(app.quick_at, Rect::new(1, input as u16 - 2, 88, 2), "the mouse is read inside the frame");

        // The lit command is the one drawn lit, and said in full underneath.
        let width = app.quick_at.width as usize;
        app.quick.as_mut().unwrap().jump(width, 'k', Instant::now());
        app.quick.as_mut().unwrap().jump(width, 'e', Instant::now());
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        let at = col(&drawn[input - 2], "/keys");
        let buf = term.backend().buffer();
        assert_eq!(buf[(at, input as u16 - 2)].bg, Color::Magenta);
        assert_ne!(buf[(at - 2, input as u16 - 2)].bg, Color::Magenta);
        assert!(drawn[input - 1].starts_with("│ /keys · the key bindings in force"));
        // The section the lit command is in is the one showing, and lit on the frame.
        assert!(drawn[input - 2].starts_with("│ /doctor  /config  /reload  /keys "), "{:?}", drawn[input - 2]);
        assert_eq!(buf[(col(&drawn[input - 3], "System"), input as u16 - 3)].bg, Color::Magenta);
        assert_ne!(buf[(col(&drawn[input - 3], "Goal"), input as u16 - 3)].bg, Color::Magenta);
        // k, u spells on to /kubenodes, in another section: the strip shows that one.
        app.close_quick();
        app.open_quick();
        for c in ['k', 'u'] {
            app.on_term(TermEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))).await;
        }
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(drawn[input - 2].contains(" /kubenodes "), "{:?}", drawn[input - 2]);
        assert!(drawn[input - 1].starts_with("│ /kubenodes · "));
        assert!(app.input.is_empty(), "the letters were not typed");
        // A click on a section's name on the frame shows it; the mouse over one does too.
        let mouse = |kind, column, row| TermEvent::Mouse(crossterm::event::MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
        let frame = input as u16 - 3;
        app.on_term(mouse(MouseEventKind::Down(MouseButton::Left), col(&drawn[frame as usize], "Session"), frame)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(drawn[input - 2].starts_with("│ /new  /clear  /clearsession "), "{:?}", drawn[input - 2]);
        app.on_term(mouse(MouseEventKind::Moved, col(&drawn[frame as usize], "View") + 1, frame)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(drawn[input - 2].starts_with("│ /panel  /files  /theme▾ "), "{:?}", drawn[input - 2]);
        // A click on the frame beside the names does nothing, and does not put the bar away.
        app.on_term(mouse(MouseEventKind::Down(MouseButton::Left), 80, frame)).await;
        assert!(app.quick.is_some());

        // With the mouse off it does not speak of one.
        app.cfg.tui.mouse = false;
        app.quick = Some(quick::Bar::open(&[]));
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(!drawn[input - 3..input].iter().any(|r| r.contains("mouse") || r.contains("click")), "{:?}", &drawn[input - 3..input]);
        app.cfg.tui.mouse = true;

        // Sliding out, it starts at the tab and its left edge runs out to the left.
        app.quick_slide = Duration::from_secs(3600);
        app.quick_since = Instant::now();
        assert!(app.sliding());
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        let edge = col(&drawn[input - 3], "╭");
        assert!(edge > 60 && edge < app.quick_tab.x, "barely out, it is a stub over the tab: {:?}", drawn[input - 3]);
        assert!(drawn[input - 2][..40].trim().is_empty(), "and the conversation still shows to its left");
        app.quick_slide = Duration::ZERO;
        assert!(!app.sliding());

        // A window that opens meanwhile has the screen: the bar is gone, and so is the tab's light.
        app.overlay = Overlay::Trace;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert!(app.quick.is_none());

        // A window too narrow for the tab goes without it; the bar still comes up, full width.
        app.overlay = Overlay::None;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(48, 20)).unwrap();
        app.open_quick();
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert_eq!(app.quick_tab, Rect::default());
        assert!(drawn.iter().any(|r| r.starts_with("╭ ◆ SUPER ")) && !drawn.iter().any(|r| r.contains("hold /")));
        // There a section does not fit: the frame says there is more of it to the right, and
        // names only the section showing.
        let strip = drawn.iter().find(|r| r.starts_with("│ /goal ")).unwrap();
        assert!(strip.ends_with('›'), "{strip:?}");
        let frame = drawn.iter().find(|r| r.starts_with("╭ ◆ SUPER ")).unwrap();
        assert!(frame.contains(" Goal ") && !frame.contains("Session"), "{frame:?}");
    }

    #[tokio::test]
    async fn the_super_bar_has_a_key_of_its_own_that_can_still_be_typed() {
        let key = |c| TermEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        let mut app = app(Vec::new(), Vec::new());
        // In an empty input it brings the bar up, and types nothing.
        app.on_term(key('/')).await;
        assert!(app.quick.is_some() && app.input.is_empty());
        // The bar works as ever from there.
        for c in "doc".chars() {
            app.on_term(key(c)).await;
        }
        assert_eq!(app.quick.as_ref().unwrap().picked(), quick::Pick::Run("/doctor".into()));
        app.on_term(TermEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))).await;
        assert!(app.quick.is_none() && app.input.is_empty(), "esc leaves nothing behind");
        // Tapped again, it puts the bar away and is typed: a tap opens the bar without
        // typing, so the second tap alone is what writes the slash. (A moment passes between
        // the taps, as it does between two presses of a key.)
        app.clock += Duration::from_millis(400);
        app.on_term(key('/')).await;
        assert!(app.quick.is_some());
        app.clock += Duration::from_millis(150);
        app.on_term(key('/')).await;
        app.clock += quick::HELD;
        app.second_tap_due();
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "/");
        // With something typed it is a character like any other.
        for c in "a/ and /b".chars() {
            app.on_term(key(c)).await;
        }
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "/a/ and /b");
        // A key with a modifier, bound in its place, works with text there too, and is never typed.
        let mut keys = KeysConfig::default();
        keys.super_bar = "ctrl+p".into();
        app.keys = Arc::new(KeyMap::from_config(&keys));
        let ctrl_p = || TermEvent::Key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.on_term(ctrl_p()).await;
        assert!(app.quick.is_some());
        app.on_term(ctrl_p()).await;
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "/a/ and /b");
        // The old key, a plain slash with the input not empty, is only a character now. (The
        // drain is cleared by hand: in the test no time passes between the key events.)
        app.slashes = quick::Slashes::default();
        app.on_term(key('/')).await;
        assert_eq!(app.input.text, "/a/ and /b/", "and the old key is only a character now");
    }

    #[tokio::test]
    async fn a_command_typed_by_hand_goes_through_the_bar_and_arrives_whole() {
        let key = |c| TermEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        // Typed straight through, the slash brings the bar up, the letters of the name jump
        // about in it, and the key that is no letter shows it was a command written by hand:
        // all of it is in the input, as if the bar had never been there.
        for text in [
            "/goal fix the tests",
            "/cd ~/Code/narsil",
            "/model son",
            "/remember buy milk",
            "/etc/hosts is wrong",
            "/ a slash and a space",
            "/./run.sh",
            "/Users/me/notes.md",
            "//goal",
            "/zzz",
        ] {
            let mut app = app(Vec::new(), Vec::new());
            for c in text.chars() {
                // Someone typing: a key every so often, none on the heels of the last.
                app.clock += Duration::from_millis(120);
                app.on_term(key(c)).await;
            }
            // What is still in the bar is a name only half typed: nothing is lost, it is there to pick.
            let (want, up) = match text {
                "//goal" => ("/goal", false),
                "/zzz" => ("", true),
                other => (other, false),
            };
            assert_eq!((app.input.text.as_str(), app.quick.is_some()), (want, up), "typed {text:?}");
        }
        // And as fast as keys can come, with no time between them, nothing is lost either.
        let mut a1 = app(Vec::new(), Vec::new());
        for c in "/cd ~/Code".chars() {
            a1.on_term(key(c)).await;
        }
        assert_eq!(a1.input.text, "/cd ~/Code");

        // Used as a bar, it is one: moved about in with the arrows, what was typed was for it.
        let mut a2 = app(Vec::new(), Vec::new());
        for c in "/go".chars() {
            a2.on_term(key(c)).await;
        }
        a2.on_term(TermEvent::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))).await;
        a2.on_term(key(' ')).await;
        assert_eq!((a2.input.text.as_str(), a2.quick.is_some()), (" ", false));
        // Brought up by a click on its tab there is no slash to put back, only what was typed.
        let mut a3 = app(Vec::new(), Vec::new());
        a3.open_quick();
        for c in "hello there".chars() {
            a3.on_term(key(c)).await;
        }
        assert_eq!(a3.input.text, "hello there");
    }

    #[tokio::test]
    async fn goal_with_nothing_to_achieve_lists_the_goals() {
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        // Picked on the bar it runs as it stands, and is not left in the input to be finished.
        let mut bar = quick::Bar::open(&[]);
        bar.step(100, true);
        assert_eq!(bar.picked(), quick::Pick::Run("/goal".into()));
        // With no goals there is no list to show: the command waits to be told what to achieve.
        let mut app = app(Vec::new(), Vec::new());
        app.command("/goal").await;
        assert!(matches!(app.overlay, Overlay::None));
        assert_eq!(app.input.text, "/goal ");
        // From the list, n starts a new one the same way. The old name of the list still runs.
        for line in ["/goal", "/goals"] {
            app.input.clear();
            app.overlay = Overlay::Goals { list: Vec::new(), sel: 0 };
            app.on_term(key(KeyCode::Char('n'))).await;
            assert!(matches!(app.overlay, Overlay::None), "{line}");
            assert_eq!(app.input.text, "/goal ", "{line}");
            app.input.clear();
            app.command(line).await;
            assert_eq!(app.input.text, "/goal ", "{line}");
        }
    }

    #[tokio::test]
    async fn clear_empties_the_screen_and_clearsession_starts_a_fresh_one() {
        let mut a = app(Vec::new(), Vec::new());
        a.session = Some(crate::store::Session {
            id: "s1".into(),
            parent_id: None,
            root_id: "s1".into(),
            goal_id: None,
            kind: "chat".into(),
            agent_name: None,
            depth: 0,
            title: "the one on screen".into(),
            cwd: "/home/me/Code/personal-site".into(),
            model: String::new(),
            perm_mode: "ask".into(),
            run_state: "idle".into(),
            system_prompt: String::new(),
            epoch_start: 0,
            strip_thinking_before: 0,
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 0,
            created_at: 0,
            updated_at: 0,
        });
        for text in ["what is the status", "of the build"] {
            a.entries.push(Entry::at(Item::User { text: text.into() }, 1));
        }
        a.entries.push(Entry::at(Item::Assistant { text: "it is green".into() }, 2));
        a.scroll = 3;
        // The screen only: the entries go, the session and its record stay.
        a.command("/clear").await;
        assert!(a.entries.is_empty() && a.stream.is_empty() && a.scroll == 0, "the screen is blank");
        assert_eq!(a.session.as_ref().map(|s| s.id.as_str()), Some("s1"), "the session stays on screen");
        assert_eq!(a.run_state, "idle");
        // Put it back the way it was, and /clearsession takes the session with it.
        for (text, msg) in [("what is the status", 1i64), ("of the build", 1), ("it is green", 2)] {
            let item = if msg == 1 { Item::User { text: text.into() } } else { Item::Assistant { text: text.into() } };
            a.entries.push(Entry::at(item, msg));
        }
        a.command("/clearsession").await;
        assert!(a.entries.is_empty(), "the screen is blank");
        assert!(a.session.is_none(), "the session is dropped: the next message starts a new one");
        assert_eq!(a.run_state, "idle");
    }

    #[tokio::test]
    async fn the_slash_held_down_keeps_the_bar_up_and_types_nothing() {
        let slash = || TermEvent::Key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        let mut app = app(Vec::new(), Vec::new());
        // The press, the keyboard's wait before it repeats, then a repeat every 30 ms.
        app.on_term(slash()).await;
        assert!(app.quick.is_some());
        app.clock += Duration::from_millis(500);
        app.on_term(slash()).await;
        // The first repeat could be a second tap. The bar does not go away and come back
        // while that is found out: it stays where it is.
        assert!(app.quick.is_some() && app.input.is_empty(), "the bar is not put away on the first repeat");
        for _ in 0..20 {
            app.clock += Duration::from_millis(30);
            app.on_term(slash()).await;
            assert!(app.quick.is_some() && app.input.is_empty(), "the bar is up, and nothing is typed, however long it is held");
        }
        // Let go, the bar is still there to be used, and a tap later puts it away as ever.
        app.clock += Duration::from_millis(800);
        app.on_term(TermEvent::Key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE))).await;
        assert!(app.quick.is_some());
        app.clock += Duration::from_millis(300);
        app.on_term(slash()).await;
        // A tap is known for one when nothing has come on its heels.
        app.second_tap_due();
        assert!(app.quick.is_some(), "not yet: a repeat could still follow");
        app.clock += quick::HELD;
        app.second_tap_due();
        assert_eq!((app.input.text.as_str(), app.quick.is_some()), ("/g/", false));
    }

    #[test]
    fn a_config_kept_by_the_release_with_the_backtick_has_the_slash() {
        let dir = std::env::temp_dir().join(format!("narsil-keys-{}-{}", std::process::id(), crate::util::new_id()));
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        paths.ensure().unwrap();
        let write = |key: &str| std::fs::write(paths.config_file(), format!("[keys]\nsuper_bar = \"{key}\"\n")).unwrap();
        let slash = KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE);
        let tick = KeyEvent::new(KeyCode::Char('`'), KeyModifiers::NONE);
        // What 0.19.0 wrote into every config it saved is read as the key that took its place.
        write("`");
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.keys.super_bar, "/");
        let map = KeyMap::from_config(&cfg.keys);
        assert_eq!((map.action(&slash), map.action(&tick)), (Some(Action::Super), None));
        // The backtick is still there for a config that asks for it by name, and any other key as it was.
        write("backtick");
        let map = KeyMap::from_config(&Config::load(&paths).unwrap().keys);
        assert_eq!((map.action(&slash), map.action(&tick)), (None, Some(Action::Super)));
        assert!(map.problems.is_empty(), "{:?}", map.problems);
        write("ctrl+space");
        assert_eq!(Config::load(&paths).unwrap().keys.super_bar, "ctrl+space");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn doctor_shows_the_checks_as_they_come_in() {
        use crate::doctor::{Check, Level};
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let check = |name: &str, level, text: &str, more: &[&str]| Check { name: name.into(), level, text: text.into(), more: more.iter().map(|m| m.to_string()).collect() };
        let mut app = app(Vec::new(), Vec::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let rows = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<String> {
            let buf = term.backend().buffer();
            (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()).collect()
        };
        let has = |drawn: &[String], what: &str| drawn.iter().any(|r| r.contains(what));

        app.command("/doctor").await;
        let Overlay::Doctor { run, looking: true, .. } = app.overlay else { panic!("the window opened, looking") };
        assert!(app.busy(), "the spinner turns while it looks");
        // The checks show as they come in, each with its mark; what is wrong says more.
        app.on_background(Bg::Doctor(run, Some(check("daemon", Level::Good, "running, pid 7", &[])))).await;
        app.on_background(Bg::Doctor(run, Some(check("sudo", Level::Note, "disabled in config", &[])))).await;
        app.on_background(Bg::Doctor(run, Some(check("obsidian", Level::Warn, "/vault (3 notes)", &["! this folder is not a vault itself"])))).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(has(&drawn, " doctor: narsil ") && has(&drawn, "looking…"), "{drawn:#?}");
        assert!(has(&drawn, "✓ daemon      running, pid 7") && has(&drawn, "· sudo        disabled in config"), "{drawn:#?}");
        assert!(has(&drawn, "! obsidian    /vault (3 notes)") && has(&drawn, "               ! this folder is not a vault itself"), "{drawn:#?}");
        // Answers to an earlier asking are let go.
        app.on_background(Bg::Doctor(run + 7, Some(check("stale", Level::Bad, "from before", &[])))).await;
        app.on_background(Bg::Doctor(run, Some(check("provider", Level::Bad, "main [NO KEY]: ERROR: 401", &[])))).await;
        app.on_background(Bg::Doctor(run, None)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        assert!(!has(&drawn, "stale") && !has(&drawn, "looking…"));
        assert!(has(&drawn, "✗ 1 problem, and 1 more thing to look at") && has(&drawn, "✗ provider    main [NO KEY]: ERROR: 401"), "{drawn:#?}");
        assert!(!app.busy());
        // r looks again, from nothing; esc closes.
        app.on_term(key(KeyCode::Char('r'))).await;
        let Overlay::Doctor { run: again, looking: true, checks, .. } = &app.overlay else { panic!("looking again") };
        assert!(*again > run && checks.is_empty());
        app.on_term(key(KeyCode::Esc)).await;
        assert!(matches!(app.overlay, Overlay::None));
        // With all well it says so.
        app.command("/doctor").await;
        let Overlay::Doctor { run, .. } = app.overlay else { panic!() };
        app.on_background(Bg::Doctor(run, Some(check("daemon", Level::Good, "running", &[])))).await;
        app.on_background(Bg::Doctor(run, None)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert!(has(&rows(&term), "✓ all is well: 1 checks passed"));
    }

    #[tokio::test]
    async fn escape_clears_what_is_typed_before_it_interrupts() {
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut app = app(Vec::new(), Vec::new());
        for c in "half a thought".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        app.on_term(key(KeyCode::Char('\n'))).await;
        assert!(!app.input.is_empty());
        // The agent is at work: the first escape takes the text and leaves the work alone.
        app.run_state = "running".into();
        app.on_term(key(KeyCode::Esc)).await;
        assert!(app.input.is_empty());
        assert_eq!(app.run_state, "running");
        // A command half typed goes the same way.
        for c in "/the".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        app.on_term(key(KeyCode::Esc)).await;
        assert!(app.input.is_empty());
        // With nothing typed it is the interrupt key it always was: here, with no session,
        // there is nothing to interrupt and nothing happens.
        app.on_term(key(KeyCode::Esc)).await;
        assert!(app.input.is_empty());
        assert_eq!(app.run_state, "running");
    }

    #[tokio::test]
    async fn kubeconfig_offers_the_contexts_on_the_super_bar() {
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut app = app(Vec::new(), Vec::new());
        // With nothing after it, its window opens on the contexts, the one in force under
        // the cursor: `auto`, the kubeconfig's own, until another is chosen.
        app.command("/kubeconfig").await;
        let Overlay::Kube { rows, sel } = &app.overlay else { panic!("the window opened") };
        assert_eq!((rows[*sel].label.as_str(), *sel), ("auto", 0));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let buf = term.backend().buffer();
        let drawn: Vec<String> = (0..24).map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect()).collect();
        assert!(drawn.iter().any(|r| r.contains(" kubeconfig: the context the cluster is read through ")), "{drawn:#?}");
        assert!(drawn.iter().any(|r| r.contains("▸ ● auto")), "the cursor, and the mark of the one in force: {drawn:#?}");
        // Choosing it keeps it, closes the window, and says what it means.
        app.on_term(key(KeyCode::Enter)).await;
        assert!(matches!(app.overlay, Overlay::None));
        assert!(app.flash.as_ref().is_some_and(|(text, _)| text.starts_with("kubeconfig: auto")), "{:?}", app.flash);
        assert_eq!((app.cfg.tui.kube_context.as_str(), crate::k8s::chosen()), ("", None));
        // Escape leaves things as they were.
        app.command("/kubeconfig").await;
        app.flash = None;
        app.on_term(key(KeyCode::Esc)).await;
        assert!(matches!(app.overlay, Overlay::None) && app.flash.is_none());
        // Picked on the super bar it opens the same window: the bar goes, the window comes.
        app.open_quick();
        for c in "kubec".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        assert_eq!(app.quick.as_ref().unwrap().picked(), quick::Pick::Run("/kubeconfig".into()));
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_none() && matches!(app.overlay, Overlay::Kube { .. }));
        app.overlay = Overlay::None;
        // A context that is not there is said, and nothing changes.
        app.command("/kubeconfig no-such-context-anywhere").await;
        assert!(app.flash.as_ref().is_some_and(|(text, _)| text.contains("no context \"no-such-context-anywhere\"")), "{:?}", app.flash);
        assert_eq!(crate::k8s::chosen(), None);
        // The window answers to its new name, and to the one it had.
        app.command("/kubenodes").await;
        assert!(matches!(app.overlay, Overlay::K8s(_)));
        app.overlay = Overlay::None;
        app.command("/k8snodes").await;
        assert!(matches!(app.overlay, Overlay::K8s(_)));
    }

    #[tokio::test]
    async fn the_super_bar_goes_by_sections_and_offers_choices() {
        let key = |code| TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let about = |app: &App| app.quick.as_ref().unwrap().about().unwrap_or_default();
        let mut app = app(Vec::new(), Vec::new());
        app.quick_at = Rect::new(0, 10, 80, 2);

        // Down goes to the next section and up comes back; tab and a digit go the same way.
        app.open_quick();
        app.on_term(key(KeyCode::Down)).await;
        assert!(about(&app).starts_with("/new "), "{}", about(&app));
        app.on_term(key(KeyCode::Tab)).await;
        assert!(about(&app).starts_with("/model "), "{}", about(&app));
        app.on_term(key(KeyCode::Up)).await;
        app.on_term(key(KeyCode::BackTab)).await;
        assert!(about(&app).starts_with("/goal "), "{}", about(&app));
        assert!(app.input.is_empty() && app.quick.is_some(), "none of it was typed, or moved anything else");
        app.on_term(key(KeyCode::Char('3'))).await;
        // What a command would change is said as it stands now.
        assert!(about(&app).contains(&format!(" · now {} · enter for the choices", app.model_in_use())), "{}", about(&app));
        app.on_term(key(KeyCode::Right)).await;
        app.on_term(key(KeyCode::Right)).await;
        app.on_term(key(KeyCode::Right)).await;
        assert_eq!(about(&app), "/ask · ask before running tools · on now");
        // With no session there is nothing to continue: it says so, is passed over, and enter
        // on it does nothing.
        app.on_term(key(KeyCode::Char('1'))).await;
        app.on_term(key(KeyCode::Right)).await;
        assert!(about(&app).starts_with("/budget "), "/continue and /pause are passed over: {}", about(&app));
        for c in "con".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        assert!(about(&app).ends_with(" · not now: no session yet"), "{}", about(&app));
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_some() && app.input.is_empty());

        // Enter on a command with choices puts them on the strip; a choice runs the command with it.
        for c in "lo".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_some() && app.logs.is_none());
        assert_eq!(about(&app), "/logs [errors] · the log, filtered, in a window");
        app.on_term(key(KeyCode::Right)).await;
        assert_eq!(about(&app), "/logs errors");
        // Esc there goes back to the commands, and the bar stays; enter comes back in.
        app.on_term(key(KeyCode::Esc)).await;
        assert!(app.quick.is_some() && about(&app).starts_with("/logs [errors] · "));
        app.on_term(key(KeyCode::Enter)).await;
        app.on_term(key(KeyCode::Char('e'))).await;
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_none() && app.input.is_empty());
        assert!(app.logs.as_ref().is_some_and(|l| l.min == 3), "/logs errors ran");
        app.overlay = Overlay::None;
        app.logs = None;

        // The command itself, first among its choices, waits in the input to be told by hand.
        app.open_quick();
        assert!(app.quick.as_ref().unwrap().tabs(200)[0].0.contains("Recent"), "what was run last now comes first");
        app.on_term(key(KeyCode::Right)).await;
        assert!(about(&app).starts_with("/logs "));
        app.on_term(key(KeyCode::Enter)).await;
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_none());
        assert_eq!(app.input.text, "/logs ");
        app.input.clear();

        // The providers come from the configuration; the models have to be asked for.
        app.cfg.providers.insert("local".into(), Default::default());
        app.open_quick();
        for c in "pr".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        app.on_term(key(KeyCode::Enter)).await;
        app.on_term(key(KeyCode::Char('l'))).await;
        assert_eq!(about(&app), "/provider local");
        app.on_term(key(KeyCode::Down)).await;
        assert!(about(&app).starts_with("/provider [name]"), "down goes back to the commands too");
        app.on_term(key(KeyCode::Left)).await;
        app.on_term(key(KeyCode::Enter)).await;
        assert!(about(&app).ends_with("asking for the choices…"), "{}", about(&app));
        // They come: the one in use is lit, they are kept for the next time, and one picked
        // is the model from then on.
        let offered = serde_json::json!({ "providers": [{ "name": "local", "kind": "", "base_url": "", "error": "", "models": ["small", "large"] }] });
        app.on_background(Bg::QuickModels(Ok(offered))).await;
        assert_eq!(app.quick_models.as_deref(), Some(&["local/small".to_string(), "local/large".to_string()][..]));
        for c in "la".chars() {
            app.on_term(key(KeyCode::Char(c))).await;
        }
        assert_eq!(about(&app), "/model local/large");
        app.on_term(key(KeyCode::Enter)).await;
        assert!(app.quick.is_none());
        assert_eq!(app.model_in_use(), "local/large");
    }

    #[test]
    fn scrolled_back_the_page_holds_still_while_more_is_written() {
        let mut app = app(Vec::new(), Vec::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 20)).unwrap();
        // The lines of the conversation on screen, without what is drawn beside or over them.
        let page = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<String> {
            let buf = term.backend().buffer();
            let rows = (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>());
            rows.filter(|r| r.trim_start().starts_with("line ")).map(|r| r.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect()
        };
        let lines = |n: usize| (0..n).map(|i| format!("line {i}\n\n")).collect::<String>();
        app.stream = lines(60);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert_eq!(page(&term).last().map(String::as_str), Some("line 59"), "at the end, the end shows");
        // At the end it goes on following what is written.
        app.stream = lines(70);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert_eq!(page(&term).last().map(String::as_str), Some("line 69"));

        // Scrolled back to read, the page stays where it is however much more comes.
        app.scroll_by(21);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let reading = page(&term);
        let back = app.scroll;
        assert!(!reading.contains(&"line 69".to_string()));
        for n in [71, 90, 200] {
            app.stream = lines(n);
            term.draw(|f| app.draw(f, f.area())).unwrap();
            assert_eq!(page(&term), reading, "with {n} lines written");
        }
        assert_eq!(app.scroll, back + 2 * 130, "and the end is that much further off");
        // Scrolling still moves it, by as much as was asked.
        app.scroll_by(-2);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert_ne!(page(&term), reading);
        app.scroll_by(2);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert_eq!(page(&term), reading);
        // What is written getting shorter (a line taken back) does not let go of the page either.
        app.stream = lines(199);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert_eq!(page(&term), reading);
        // Back at the end, it follows again.
        app.scroll = 0;
        app.stream = lines(210);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        assert_eq!(page(&term).last().map(String::as_str), Some("line 209"));
    }

    #[test]
    fn a_code_block_copy_tag_maps_to_its_cells_and_nothing_else() {
        let mut a = app(vec![], vec![]);
        a.entries.push(Entry::at(Item::Assistant { text: "Run:\n```sh\ncargo test\n```".into() }, 1));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 10)).unwrap();
        term.draw(|f| a.draw_transcript(f, f.area())).unwrap();
        // Rows: "Run:" (0), "  sh [Copy]" (1), "  cargo test" (2). The pane's text starts at
        // column 1, and the tag sits at columns 5..11 of the line, so 6..12 on screen.
        assert_eq!(a.copy_at(6, 1), Some("cargo test"));
        assert_eq!(a.copy_at(11, 1), Some("cargo test"));
        assert_eq!(a.copy_at(12, 1), None, "one cell past the tag");
        assert_eq!(a.copy_at(5, 1), None, "the language label is not the button");
        assert_eq!(a.copy_at(6, 2), None, "the block's text line is not the button");
    }

    #[test]
    fn clicking_an_entrys_first_line_copies_the_whole_entry() {
        let mut a = app(vec![], vec![]);
        // A user message with wrapped lines, a tool call with a long collapsed output, and
        // a divider: three ways to be on screen.
        a.entries.push(Entry::at(Item::User { text: "what is the status of nscale serverless prod".into() }, 1));
        a.entries.push(Entry::at(
            Item::Tool {
                id: "t".into(),
                name: "bash".into(),
                input: serde_json::json!({ "command": "seq 20" }),
                output: Some((1..=12).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n")),
                is_error: false,
                running: false,
                agents: Vec::new(),
            },
            2,
        ));
        a.entries.push(Entry::at(Item::Divider { text: "later".into() }, 3));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 30)).unwrap();
        term.draw(|f| a.draw_transcript(f, f.area())).unwrap();
        // The transcript pane's text starts at screen column 1, so the entry marks sit at
        // columns 1..3. A click anywhere on a message's first-line mark copies the entry's
        // full text, unwrapped — the opposite pane's text is never part of it.
        assert_eq!(a.copy_at(1, 0), Some("what is the status of nscale serverless prod"));
        assert_eq!(a.copy_at(2, 0), Some("what is the status of nscale serverless prod"));
        assert_eq!(a.copy_at(3, 0), None, "past the mark");
        let expected = "bash {\"command\":\"seq 20\"}\n".to_string()
            + &(1..=12).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        assert_eq!(a.copy_at(1, 3), Some(expected.as_str()), "the tool's mark copies call and full output");
        // The line under the prompt is [copy] and [retry], not the mark, and not a code-block copy.
        assert_eq!(a.copy_at(1, 1), None, "the indent under the prompt is not the mark");
        assert_eq!(a.prompt_at(1, 0), None, "the mark stays the copy of the whole entry");
        assert!(matches!(a.prompt_at(3, 1), Some(PromptHit::Copy(t)) if t == "what is the status of nscale serverless prod"));
        assert!(matches!(a.prompt_at(10, 1), Some(PromptHit::Retry(t)) if t == "what is the status of nscale serverless prod"));
        assert_eq!(a.prompt_at(2, 1), None, "one cell before [copy]");
        assert_eq!(a.prompt_at(9, 1), None, "the gap between the tags");
    }

    #[tokio::test]
    async fn dragging_over_the_conversation_selects_it_and_copies_what_was_written() {
        use crossterm::event::MouseEvent;
        let mouse = |kind, column, row| TermEvent::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
        let left = MouseButton::Left;
        let mut a = app(vec![], vec![]);
        let said = "The quick brown fox jumps over the lazy dog and then keeps on going for a good while yet.";
        a.entries.push(Entry::at(Item::User { text: "go on".into() }, 1));
        a.entries.push(Entry::at(Item::Assistant { text: said.into() }, 2));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(42, 10)).unwrap();
        term.draw(|f| a.draw_transcript(f, f.area())).unwrap();
        // Rows: "› go on" (0), [copy] [retry] (1), a gap (2), the reply wrapped over rows 3 to 5. The text starts at column 1.
        let lit = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<(u16, u16)> {
            let buf = term.backend().buffer();
            let mut cells = Vec::new();
            for y in 0..10 {
                for x in 0..42 {
                    if buf[(x, y)].modifier.contains(Modifier::REVERSED) {
                        cells.push((x, y));
                    }
                }
            }
            cells
        };
        // A press that never moves selects nothing, and leaves the clipboard alone.
        a.on_term(mouse(MouseEventKind::Down(left), 5, 2)).await;
        a.on_term(mouse(MouseEventKind::Up(left), 5, 2)).await;
        assert_eq!(a.select, None);
        // Pressed on the mark of the request and pulled to the end of the reply: both, without
        // the mark, the reply on one line.
        a.on_term(mouse(MouseEventKind::Down(left), 1, 0)).await;
        a.on_term(mouse(MouseEventKind::Drag(left), 40, 5)).await;
        assert_eq!(a.selected_text().as_deref(), Some(format!("go on\n\n{said}").as_str()));
        term.draw(|f| a.draw_transcript(f, f.area())).unwrap();
        let cells = lit(&term);
        assert!(cells.contains(&(3, 0)) && !cells.contains(&(1, 0)), "the text is lit and the mark is not: {cells:?}");
        assert!(!cells.iter().any(|(_, y)| *y == 1), "an empty line has nothing to light");
        a.on_term(mouse(MouseEventKind::Up(left), 40, 5)).await;
        assert_eq!(a.flash.as_ref().map(|f| f.0.as_str()), Some("copied 3 lines to the clipboard"));
        assert!(a.select.as_ref().is_some_and(|s| !s.held), "it stays lit once copied");
        // Pulled backwards, and off the side of the text: the same as forwards.
        a.on_term(mouse(MouseEventKind::Down(left), 9, 4)).await;
        a.on_term(mouse(MouseEventKind::Drag(left), 0, 3)).await;
        let first_row = said.split_at(said[..40].rfind(' ').unwrap()).0;
        let picked = a.selected_text().expect("a selection");
        assert!(picked.starts_with(first_row) && !picked.contains('\n'), "{picked:?}");
        a.on_term(mouse(MouseEventKind::Up(left), 0, 3)).await;
        // Esc lets go of it and does nothing else; so does the key that would stop the agent.
        a.on_term(TermEvent::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))).await;
        assert_eq!(a.select, None);
        term.draw(|f| a.draw_transcript(f, f.area())).unwrap();
        assert!(lit(&term).is_empty());
        // Two presses in one cell take the word there, three the whole line of text.
        a.on_term(mouse(MouseEventKind::Down(left), 6, 3)).await;
        a.on_term(mouse(MouseEventKind::Up(left), 6, 3)).await;
        a.on_term(mouse(MouseEventKind::Down(left), 6, 3)).await;
        assert_eq!(a.selected_text().as_deref(), Some("quick"));
        assert_eq!(a.flash.as_ref().map(|f| f.0.as_str()), Some("copied 5 characters to the clipboard"));
        a.on_term(mouse(MouseEventKind::Up(left), 6, 3)).await;
        a.on_term(mouse(MouseEventKind::Down(left), 6, 3)).await;
        assert_eq!(a.selected_text().as_deref(), Some(said));
        // A window over the conversation keeps the mouse to itself.
        a.select = None;
        a.overlay = Overlay::Text { title: "t".into(), lines: vec!["x".into()], scroll: 0 };
        a.on_term(mouse(MouseEventKind::Down(left), 6, 2)).await;
        a.on_term(mouse(MouseEventKind::Drag(left), 20, 3)).await;
        assert_eq!(a.select, None);
    }

    #[tokio::test]
    async fn a_drag_past_the_edge_of_the_conversation_takes_the_page_with_it() {
        use crossterm::event::MouseEvent;
        let mouse = |kind, column, row| TermEvent::Mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
        let mut a = app(vec![], vec![]);
        let text = (0..40).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        a.entries.push(Entry::at(Item::Assistant { text }, 1));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(30, 12)).unwrap();
        // The conversation is drawn from row 2 down, ten rows of it: lines 30 to 39.
        let area = Rect::new(0, 2, 30, 10);
        term.draw(|f| a.draw_transcript(f, area)).unwrap();
        a.on_term(mouse(MouseEventKind::Down(MouseButton::Left), 1, 6)).await;
        for _ in 0..3 {
            a.on_term(mouse(MouseEventKind::Drag(MouseButton::Left), 1, 0)).await;
            term.draw(|f| a.draw_transcript(f, area)).unwrap();
        }
        assert_eq!(a.scroll, 3, "three steps above the top, three lines back");
        assert_eq!(a.selected_text().as_deref(), Some("line 27\nline 28\nline 29\nline 30\nline 31\nline 32\nline 33\nl"));
    }

    #[test]
    fn objectives_group_work_into_trees_and_label_them() {
        let mut a = item("a", "Fix the roof", "open");
        a.goal = "g1".into();
        let b = item("b", "Paint the shed", "open");
        let c = item("c", "Old done tree", "done");
        let mut d = item("d", "Closed but anchored", "done");
        d.goal = "g3".into();
        let mut e = item("e", "A part, not a tree", "open");
        e.parent = Some("a".into());
        let mut f = item("f", "Hidden by its goal", "open");
        f.goal = "g4".into();
        let h = item("h", "Hidden by its id", "open");

        let goals = vec![
            goal("g1", "Repair the roof"),
            goal("g2", "Finished tree"),
            goal("g3", "Kept goal"),
            goal("g4", "Secret"),
        ];
        let mut app = app(vec![a, b, c, d, e, f, h], goals);
        // A closed tree stays only while this session has touched it; h and f are hidden.
        app.work_anchors.insert("d".into(), 1);
        app.work_hidden = vec![HiddenObjective { id: "h".into(), goal: String::new() }, HiddenObjective { id: String::new(), goal: "g4".into() }];

        let objectives = app.objectives();
        let ids: Vec<&str> = objectives.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "d"]);
        // The goal's objective names the tree; a tree without a goal falls back to its title.
        assert_eq!(objectives[0].label, "Repair the roof");
        assert_eq!(objectives[0].goal, Some("g1".to_string()));
        assert_eq!(objectives[1].label, "Paint the shed");
        assert_eq!(objectives[1].goal, None);
        assert_eq!(objectives[2].label, "Kept goal");
        assert_eq!(objectives[2].goal, Some("g3".to_string()));
    }

    #[test]
    fn work_section_expands_the_focused_tree_and_collapses_the_rest() {
        let mut a = item("a", "Alpha", "open");
        a.goal = "g1".into();
        let mut a1 = item("a1", "Alpha step", "done");
        a1.parent = Some("a".into());
        let b = item("b", "Beta", "open");

        let mut app = app(vec![a, a1, b], vec![goal("g1", "Launch the alpha")]);
        app.panel_objective = 0; // focus on Alpha
        app.work_hidden = vec![HiddenObjective { id: "gone".into(), goal: String::new() }];

        let (rows, spans) = app.work_section(&[]);
        let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts[0], "WORK · 1/2 done");
        assert_eq!(texts[1], "◆ Launch the alpha");
        assert!(texts[2].starts_with("Alpha"), "{texts:?}");
        assert_eq!(texts[3], "Alpha step");
        assert_eq!(texts[4], "▸ Beta · 0/1");
        assert_eq!(texts[5], "+1 hidden · enter restores");
        // The focused tree's root row carries the goal so enter switches to it; the
        // collapsed tree carries its own (here none). The hidden row asks to restore.
        assert_eq!(rows[2].goal, Some("g1".to_string()));
        assert_eq!(rows[4].goal, None);
        assert!(rows[5].restore);
        // The focused tree spans its own rows; the collapsed tree and the hidden row
        // together form the second span, so up/down from a tree can reach the restore row.
        assert_eq!(spans, vec![(0, 2), (2, 4)]);
    }

    #[test]
    fn work_section_shows_the_hidden_row_when_everything_is_hidden() {
        let mut a = item("a", "Alpha", "open");
        a.goal = "g1".into();
        let mut app = app(vec![a], vec![goal("g1", "Launch the alpha")]);
        app.work_hidden = vec![HiddenObjective { id: "a".into(), goal: "g1".into() }];

        let (rows, spans) = app.work_section(&[]);
        assert_eq!(rows.len(), 1, "{:?}", rows.iter().map(|r| &r.text).collect::<Vec<_>>());
        assert_eq!(rows[0].text, "+1 hidden · enter restores");
        assert!(rows[0].restore);
        assert!(spans.is_empty());
    }

    #[test]
    fn vault_notes_filter_by_path_and_ignore_case() {
        let notes = |paths: &[&str]| paths.iter().map(std::path::PathBuf::from).collect::<Vec<_>>();
        let notes = notes(&["Areas/Health.md", "Projects/Tideline.md", "narsil/Memory/Health note.md", "Journal/2026-12-01.md"]);
        // Empty and slash-only searches show everything, in order.
        assert_eq!(vault_notes_matching(&notes, ""), vec![0, 1, 2, 3]);
        assert_eq!(vault_notes_matching(&notes, "/"), vec![0, 1, 2, 3]);
        // A query matches anywhere in the path, not just the file name, and ignores case.
        assert_eq!(vault_notes_matching(&notes, "/health"), vec![0, 2]);
        assert_eq!(vault_notes_matching(&notes, "/HEALTH"), vec![0, 2]);
        assert_eq!(vault_notes_matching(&notes, "/projects"), vec![1]);
        assert_eq!(vault_notes_matching(&notes, "/zzz"), Vec::<usize>::new());
    }

    #[test]
    fn both_side_panels_fit_from_an_ordinary_window_up() {
        // (window, explorer, objectives): both are there, and the conversation keeps room to be read.
        for total in [80u16, 91, 100, 120, 160, 240] {
            let (files, panel) = side_widths(total, true, true, false);
            assert!(files >= 20 && panel >= 24, "at {total} columns: explorer {files}, objectives {panel}");
            assert!(total - files - panel >= 34, "at {total} columns the conversation is left {}", total - files - panel);
            assert!(files <= 38 && panel <= 46, "at {total} columns the panels have taken too much: {files}, {panel}");
        }
        // The window this was reported in: 91 columns.
        assert_eq!(side_widths(91, true, true, false), (23, 27));
        assert_eq!(side_widths(80, true, true, true), (20, 24), "and the classic 80");

        // One alone takes a little more, and still leaves the conversation its room.
        assert_eq!(side_widths(91, true, false, false), (22, 0));
        assert_eq!(side_widths(91, false, true, false), (0, 30));
        assert_eq!(side_widths(200, true, false, false), (38, 0));
        assert_eq!(side_widths(200, false, true, false), (0, 46));
        assert_eq!(side_widths(91, false, false, true), (0, 0));

        // Too narrow for both: the one asked for last stays. Too narrow for either: the conversation has it all.
        assert_eq!(side_widths(70, true, true, true), (20, 0));
        assert_eq!(side_widths(70, true, true, false), (0, 24));
        assert_eq!(side_widths(50, true, true, true), (0, 0));
        assert_eq!(side_widths(50, false, true, false), (0, 0));
    }

    #[tokio::test]
    async fn a_multiline_paste_is_a_chip_and_hover_shows_its_top() {
        use crossterm::event::MouseEvent;
        let mut app = app(Vec::new(), Vec::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let rows = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<String> {
            let buf = term.backend().buffer();
            (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
        };
        let mouse = |column, row| TermEvent::Mouse(MouseEvent { kind: MouseEventKind::Moved, column, row, modifiers: KeyModifiers::NONE });

        // Two chips: hover on the first shows that paste, hover elsewhere shows the latest.
        let first = "alpha\nsecret-alpha";
        let second: String = (0..12).map(|i| format!("line {i:02} of the paste")).collect::<Vec<_>>().join("\n");
        app.on_term(TermEvent::Paste(first.into())).await;
        for c in " and ".chars() {
            app.on_term(TermEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))).await;
        }
        app.on_term(TermEvent::Paste(second)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        let whole = drawn.join("\n");
        assert!(whole.contains("[pasted 2 lines] and [pasted 12 lines]"), "{whole}");
        assert!(!whole.contains("secret-alpha") && !whole.contains("line 05 of the paste"), "the body stays out of the input: {whole}");
        let at = app.input_at;
        let chip = &term.backend().buffer()[(at.x + 2, at.y + 1)];
        assert_eq!((chip.symbol(), chip.fg, chip.bg), ("[", Color::Black, Color::Cyan), "the chip is a box");

        // On the first chip: that paste, not the later one.
        app.on_term(mouse(at.x + 4, at.y + 1)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let whole = rows(&term).join("\n");
        assert!(whole.contains("pasted 2 lines") && whole.contains("secret-alpha"), "{whole}");
        assert!(!whole.contains("line 00 of the paste"), "a chip shows its own paste: {whole}");

        // Anywhere else on the input: the latest paste, the top of it, and how much is left.
        app.on_term(mouse(at.x + at.width - 3, at.y + 1)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let whole = rows(&term).join("\n");
        assert!(whole.contains("pasted 12 lines") && whole.contains("line 00 of the paste") && whole.contains("line 09 of the paste"), "{whole}");
        assert!(whole.contains("… 2 more") && !whole.contains("line 11 of the paste"), "{whole}");

        // Off the input, the box goes away.
        app.on_term(mouse(1, 1)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let whole = rows(&term).join("\n");
        assert!(!whole.contains("secret-alpha") && !whole.contains("line 00 of the paste"), "{whole}");

        // One line stays text.
        app.input.clear();
        app.on_term(TermEvent::Paste("just one line".into())).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let whole = rows(&term).join("\n");
        assert!(whole.contains("just one line") && !whole.contains("[pasted"), "{whole}");
    }

    #[tokio::test]
    async fn a_copied_image_is_a_chip_and_hover_shows_its_path() {
        use crossterm::event::MouseEvent;
        let mut app = app(Vec::new(), Vec::new());
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        let rows = |term: &ratatui::Terminal<ratatui::backend::TestBackend>| -> Vec<String> {
            let buf = term.backend().buffer();
            (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
        };
        let mouse = |column, row| TermEvent::Mouse(MouseEvent { kind: MouseEventKind::Moved, column, row, modifiers: KeyModifiers::NONE });
        let path = std::path::Path::new("/var/tmp/clipboard-shot.png");

        app.input.insert_image(path);
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let drawn = rows(&term);
        let whole = drawn.join("\n");
        assert!(whole.contains("[image]"), "{whole}");
        assert!(!whole.contains("clipboard-shot"), "the path stays out until hover: {whole}");
        let at = app.input_at;
        let chip = &term.backend().buffer()[(at.x + 2, at.y + 1)];
        assert_eq!((chip.symbol(), chip.fg, chip.bg), ("[", Color::Black, Color::Cyan), "the chip is a box");

        app.on_term(mouse(at.x + 4, at.y + 1)).await;
        term.draw(|f| app.draw(f, f.area())).unwrap();
        let whole = rows(&term).join("\n");
        assert!(whole.contains("image") && whole.contains("/var/tmp/clipboard-shot.png"), "{whole}");
        assert!(!whole.contains("[image: "), "hover shows the path, not the mark: {whole}");
    }

    #[test]
    fn vim_keys_scroll_a_file_view() {
        let scroll = |a: &App| match &a.overlay {
            Overlay::Text { scroll, .. } => *scroll,
            _ => panic!("expected a text overlay"),
        };
        let open = |n: usize| {
            let mut app = app(vec![], vec![]);
            app.overlay = Overlay::Text { title: "a.rs".into(), lines: (0..n).map(|i| format!("line {i}")).collect(), scroll: 50 };
            app.view_h = 24; // page 20, half-page 10
            app.text_body = 20; // the window shows 20 lines at once
            app
        };
        let key = |code: KeyCode, mods: KeyModifiers| KeyEvent::new(code, mods);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = open(100);
        let bottom = 100usize.saturating_sub(20); // first line of the last screenful

        rt.block_on(app.overlay_key(key(KeyCode::Char('g'), KeyModifiers::NONE)));
        rt.block_on(app.overlay_key(key(KeyCode::Char('g'), KeyModifiers::NONE)));
        assert_eq!(scroll(&app), 0, "gg goes to the top");

        rt.block_on(app.overlay_key(key(KeyCode::Char('G'), KeyModifiers::NONE)));
        assert_eq!(scroll(&app), bottom, "G goes to the bottom");

        rt.block_on(app.overlay_key(key(KeyCode::Up, KeyModifiers::NONE)));
        assert_eq!(scroll(&app), bottom - 1, "up from the bottom moves at once, no dead zone");

        rt.block_on(app.overlay_key(key(KeyCode::Char('G'), KeyModifiers::NONE)));
        rt.block_on(app.overlay_key(key(KeyCode::Char('d'), KeyModifiers::CONTROL)));
        assert_eq!(scroll(&app), bottom, "ctrl+d at the bottom stays put");

        rt.block_on(app.overlay_key(key(KeyCode::Char('u'), KeyModifiers::CONTROL)));
        assert_eq!(scroll(&app), bottom - 10, "ctrl+u scrolls up half a page");

        rt.block_on(app.overlay_key(key(KeyCode::Char('f'), KeyModifiers::CONTROL)));
        assert_eq!(scroll(&app), bottom, "ctrl+f scrolls down a page, clamped at the bottom");

        rt.block_on(app.overlay_key(key(KeyCode::Char('b'), KeyModifiers::CONTROL)));
        assert_eq!(scroll(&app), bottom - 20, "ctrl+b scrolls up a page");

        // A lone g that is not followed by another g just scrolls normally.
        let mut lone = open(100);
        rt.block_on(lone.overlay_key(key(KeyCode::Char('g'), KeyModifiers::NONE)));
        rt.block_on(lone.overlay_key(key(KeyCode::Char('j'), KeyModifiers::NONE)));
        assert_eq!(scroll(&lone), 51, "g then j is a normal j, not a jump");
    }

    /// A window of text as it is drawn on a screen this size.
    fn drawn(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        term.draw(|f| app.draw_overlay(f, f.area())).unwrap();
        term.backend().buffer().clone()
    }

    fn rows_of(buffer: &ratatui::buffer::Buffer) -> Vec<String> {
        (0..buffer.area.height).map(|y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect()).collect()
    }

    fn text_window(lines: usize, scroll: usize) -> App {
        let mut app = app(vec![], vec![]);
        app.view_h = 40;
        app.overlay = Overlay::Text { title: "a".into(), lines: (0..lines).map(|i| format!("line {i}.")).collect(), scroll };
        app
    }

    #[test]
    fn a_file_is_drawn_as_it_is_written() {
        let dir = std::env::temp_dir().join(format!("narsil-drawn-{}", crate::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&dir).args(args).status().unwrap().success());
        let path = dir.join("list.md");
        std::fs::write(&path, "- kept\n@kept\n\tindented\nold\n").unwrap();
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["-c", "user.email=a@b", "-c", "user.name=t", "commit", "-q", "-m", "first"]);
        std::fs::write(&path, "- kept\n@kept\n\tindented\nnew\n").unwrap();

        let mut app = app(vec![], vec![]);
        app.open_file(&files::Row { path, name: "list.md".into(), depth: 0, dir: false, open: false, mark: files::Mark::None, anchor: None, elsewhere: false });
        let buffer = drawn(&mut app, 80, 24);
        let rows = rows_of(&buffer);
        let colour = |text: &str| {
            let y = rows.iter().position(|r| r.contains(text)).unwrap_or_else(|| panic!("{text:?} is not in {rows:#?}"));
            let x = rows[y].chars().position(|c| c == text.chars().next().unwrap()).unwrap();
            buffer[(x as u16, y as u16)].fg
        };
        // A list's own dash took nothing out, and a decorator heads no hunk.
        assert_eq!((colour("- kept"), colour("@kept")), (Color::Reset, Color::Reset));
        assert_eq!((colour("-old"), colour("+new"), colour("@@ ")), (Color::Red, Color::Green, Color::Cyan));
        assert!(rows.iter().any(|r| r.contains("     indented")), "a tab is drawn as room: {rows:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_window_holds_more_lines_than_a_height_can_count() {
        for lines in [65_530, 65_533, 65_540] {
            let rows = rows_of(&drawn(&mut text_window(lines, 0), 100, 40));
            assert_eq!(rows.iter().filter(|r| r.contains("line ")).count(), 32, "{lines} lines fill the window");
        }
    }

    #[test]
    fn a_window_moves_from_where_it_is_seen_to_be() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let top = |app: &mut App| {
            let rows = rows_of(&drawn(app, 100, 44));
            let first = rows.iter().find_map(|r| r.split_once("line ")).expect("a line in the window").1;
            first.split('.').next().unwrap().parse::<usize>().unwrap()
        };
        let ctrl = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let plain = |code: KeyCode| KeyEvent::new(code, KeyModifiers::NONE);
        // One that follows its end is set past it; the first press moves it all the same.
        for (key, moved) in [(ctrl('u'), 18), (ctrl('b'), 36), (plain(KeyCode::PageUp), 36), (plain(KeyCode::Up), 1)] {
            let mut app = text_window(500, 500);
            app.live_view = Some(("/stats", Instant::now(), true));
            assert_eq!(top(&mut app), 464);
            rt.block_on(app.overlay_key(key));
            assert_eq!(top(&mut app), 464 - moved, "{key:?}");
            assert!(app.live_view.is_some_and(|v| !v.2), "and it follows no more");
        }
        // The wheel stops at the end, and stops the following too.
        let mut app = text_window(100, 0);
        for _ in 0..60 {
            top(&mut app);
            app.scroll_by(-3);
        }
        assert_eq!(top(&mut app), 64);
        app.scroll_by(1);
        assert_eq!(top(&mut app), 63, "one step back moves at once");
        rt.block_on(app.overlay_key(plain(KeyCode::Char('k'))));
        assert_eq!(top(&mut app), 62);
        app.live_view = Some(("/stats", Instant::now(), true));
        app.scroll_by(3);
        assert_eq!((top(&mut app), app.live_view.map(|v| v.2)), (59, Some(false)));
    }

    #[test]
    fn the_log_pages_down_on_ctrl_f_and_follows_on_f() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut app = text_window(500, 0);
        app.logs = Some(LogView { min: 0, mine: false, find: String::new(), typing: false, wrap: false });
        app.live_view = Some(("/logs", Instant::now(), false));
        drawn(&mut app, 100, 44);
        let press = |app: &mut App, c: char, mods: KeyModifiers| {
            rt.block_on(app.overlay_key(KeyEvent::new(KeyCode::Char(c), mods)));
            let Overlay::Text { scroll, .. } = &app.overlay else { panic!("the log is still open") };
            (*scroll, app.live_view.is_some_and(|v| v.2))
        };
        assert_eq!(press(&mut app, 'f', KeyModifiers::CONTROL), (36, false), "a page down, the log left as it was");
        // A g, something else, and a g is not gg.
        press(&mut app, 'g', KeyModifiers::NONE);
        press(&mut app, 'j', KeyModifiers::NONE);
        assert_eq!(press(&mut app, 'g', KeyModifiers::NONE).0, 37);
        assert_eq!(press(&mut app, 'g', KeyModifiers::NONE).0, 0);
        assert!(press(&mut app, 'f', KeyModifiers::NONE).1, "f alone goes back to following");
    }
}
