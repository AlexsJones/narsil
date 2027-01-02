//! The super bar: a drawer of the slash commands that slides out above the input
//! when `/` is held down. The commands stand in sections; the arrows, letters,
//! digits and the mouse go about them, and enter or a click picks.

use std::time::{Duration, Instant};

use super::complete::{Cmd, commands};
#[cfg(test)]
use super::complete::COMMANDS;

/// Slashes closer together than this are a key held down and repeating, not
/// a key pressed again: keyboards repeat many times faster, fingers do not.
const REPEAT: Duration = Duration::from_millis(200);

/// Letters further apart than this no longer spell the same word.
const SPELLING: Duration = Duration::from_secs(1);

/// Slashes one after the other closer together than this are one key held down, and never
/// a key tapped twice: keyboards repeat faster than this, and fingers cannot.
pub const HELD: Duration = Duration::from_millis(90);

/// The slashes as they arrive, to tell a key still held down from one tapped
/// again. No terminal says when a key comes up, but every one repeats a key
/// held down; these are told by their coming close behind the one before.
#[derive(Default)]
pub struct Slashes {
    last: Option<Instant>,
    /// The slash that just arrived came on the heels of another.
    rapid: bool,
    /// The bar closed with the key still down: what it goes on repeating is
    /// nobody's typing.
    draining: bool,
    /// The key before the slash that just arrived was a slash too.
    running: bool,
    /// The slash that just arrived is the key held down and repeating: it came straight
    /// after another, sooner than a finger could press again.
    repeating: bool,
}

impl Slashes {
    /// A slash arrived. True when it is to be thrown away: the key is still
    /// down from a bar that has since closed.
    pub fn seen(&mut self, now: Instant) -> bool {
        self.rapid = self.last.is_some_and(|at| now.duration_since(at) < REPEAT);
        self.repeating = self.running && self.last.is_some_and(|at| now.duration_since(at) < HELD);
        self.running = true;
        self.last = Some(now);
        self.draining &= self.rapid;
        self.draining
    }

    /// The bar closed. If the key is still repeating, the rest of its run is thrown away.
    pub fn closed(&mut self, now: Instant) {
        self.draining = self.last.is_some_and(|at| now.duration_since(at) < REPEAT);
    }

    /// The key was pressed again on purpose, to put the bar away and be typed: what follows it
    /// is typing, not a key still held down from before.
    pub fn typed(&mut self) {
        self.draining = false;
    }

    /// Some other key was pressed: the next slash does not follow a slash.
    pub fn other(&mut self) {
        self.running = false;
    }

    /// Whether the slash that just arrived is the key held down, repeating, and not a tap.
    pub fn repeating(&self) -> bool {
        self.repeating
    }
}

/// A section of the bar: a handful of commands that belong together.
pub struct Section {
    pub name: &'static str,
    pub commands: &'static [&'static str],
}

const fn section(name: &'static str, commands: &'static [&'static str]) -> Section {
    Section { name, commands }
}

/// Every command, in the section it is found under. The order they are
/// offered in when typed by hand is `COMMANDS`' own, and is not this one.
pub const SECTIONS: &[Section] = &[
    section("Goal", &["/goal", "/continue", "/pause", "/budget", "/cleargoal", "/agents", "/back"]),
    section("Session", &["/new", "/clear", "/clearsession", "/sessions", "/resume", "/title", "/cd", "/ssh", "/compact", "/resend", "/quit"]),
    section("Model", &["/model", "/provider", "/auto", "/ask", "/voice"]),
    section("Memory", &["/memory", "/remember", "/forget", "/vault"]),
    section("View", &["/panel", "/files", "/theme", "/phone"]),
    section("Inspect", &["/trace", "/stats", "/usage", "/logs", "/kubenodes", "/kubeconfig"]),
    section("System", &["/doctor", "/config", "/reload", "/keys", "/mcp", "/packs", "/daemonrestart", "/wizard", "/help"]),
];

#[cfg(not(test))]
static WITH_PACKS: super::complete::Shared<&'static [Section]> = super::complete::Shared::new(SECTIONS);
#[cfg(test)]
thread_local!(static WITH_PACKS: std::cell::Cell<&'static [Section]> = const { std::cell::Cell::new(SECTIONS) });

/// The sections with the packs' commands after them: a section to each pack
/// while there are digits to go round (one to a section), or else one for all.
pub fn add_packs(packs: &[crate::pack::Pack]) {
    let leak = |s: &str| -> &'static str { Box::leak(s.to_string().into_boxed_str()) };
    let names = |p: &crate::pack::Pack| -> Vec<&'static str> { p.commands.iter().filter(|c| super::complete::pack_command(&c.name).is_some()).map(|c| leak(&c.name)).collect() };
    let mut all: Vec<Section> = SECTIONS.iter().map(|s| section(s.name, s.commands)).collect();
    let packs: Vec<&crate::pack::Pack> = packs.iter().filter(|p| !names(p).is_empty()).collect();
    if SECTIONS.len() + packs.len() <= 9 {
        for p in packs {
            let mut title = p.name.clone();
            title[..1].make_ascii_uppercase();
            all.push(section(leak(&title), Box::leak(names(p).into_boxed_slice())));
        }
    } else {
        let every: Vec<&'static str> = packs.iter().flat_map(|p| names(p)).collect();
        all.push(section("Packs", Box::leak(every.into_boxed_slice())));
    }
    WITH_PACKS.set(Box::leak(all.into_boxed_slice()));
}

/// Every section: narsil's own (`SECTIONS`), then the packs'.
pub fn sections() -> &'static [Section] {
    WITH_PACKS.get()
}

/// The section of the commands run last, in front of the others once there are any.
const RECENT: &str = "Recent";

/// How many of the commands run last are kept for it.
pub const RECENT_KEPT: usize = 6;

/// The commands whose choices the bar offers itself: enter on one swaps the strip for them.
const CHOOSERS: &[&str] = &["/theme", "/model", "/provider", "/logs"];

/// The commands that, run with nothing after them, open a window to choose in: picked on
/// the bar they run so, instead of waiting in the input to be told what they could take.
const WINDOWS: &[&str] = &["/goal", "/kubeconfig"];

/// Where a command is in `commands()`, by its name.
pub fn find(name: &str) -> Option<usize> {
    commands().iter().position(|c| c.name == name)
}

/// Whether the bar offers choices for command `i`.
pub fn offers(i: usize) -> bool {
    CHOOSERS.contains(&commands()[i].name)
}

/// A command run just now goes to the front of the ones run last.
pub fn ran(recent: &mut Vec<usize>, name: &str) {
    if let Some(i) = find(name) {
        recent.retain(|r| *r != i);
        recent.insert(0, i);
        recent.truncate(RECENT_KEPT);
    }
}

/// How wide the labels are, side by side.
fn width_of(labels: &[String]) -> usize {
    labels.iter().map(|l| l.chars().count()).sum()
}

/// The label at column `at` of the strip; none past its end.
fn label_at(labels: &[String], at: usize) -> Option<usize> {
    let mut end = 0;
    for (i, l) in labels.iter().enumerate() {
        end += l.chars().count();
        if at < end {
            return Some(i);
        }
    }
    None
}

/// The columns of the strip label `i` takes: from, and up to but not including.
fn columns_of(labels: &[String], i: usize) -> (usize, usize) {
    let from = width_of(&labels[..i]);
    (from, from + labels[i].chars().count())
}

/// The words of `text`, in small letters: what a search looks through.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// Which of `keys` (a name, and everything said of it) the letters `typed` find: those with
/// a word starting with them. Only the start of a word: letters found anywhere would find
/// something for almost any two typed, and two commands' first letters typed one after the
/// other have to stay two jumps.
fn search(keys: &[(String, String)], typed: &str) -> Vec<usize> {
    (0..keys.len()).filter(|i| words(&keys[*i].1).any(|w| w.starts_with(typed))).collect()
}

/// The name the letters `typed` are in, where they start no name and no word: the first
/// that holds them, together, anywhere (`nod` is in kubenodes). Only from three letters on,
/// and only together: two letters, or letters scattered, are in almost every name, and
/// would take the first letter of the next command wanted for more of the last one.
fn fuzzy(keys: &[(String, String)], typed: &str) -> Option<usize> {
    (typed.chars().count() >= 3).then(|| keys.iter().position(|k| k.0.contains(typed))).flatten()
}

/// A command said in full: its name, what it takes, what it does.
fn said(c: &Cmd) -> String {
    if c.args.is_empty() { format!("{} · {}", c.name, c.does) } else { format!("{} {} · {}", c.name, c.args, c.does) }
}

/// A section as it stands on the bar: the digit that goes to it, and its commands.
#[derive(Debug, PartialEq)]
struct Group {
    name: &'static str,
    key: char,
    items: Vec<usize>,
}

/// The choices of one command, while the strip shows them in place of the commands. The
/// command itself stands first on the strip, for saying something else by hand.
#[derive(Debug, PartialEq)]
struct Choices {
    cmd: usize,
    items: Vec<String>,
    /// What is lit: 0 the command itself, then the choices.
    sel: usize,
    /// The choice in force now, if one of them is.
    current: Option<String>,
    /// The choices have been asked for and are not here yet.
    waiting: bool,
}

/// How a piece of the strip is to look.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Look {
    Plain,
    Lit,
    /// A command that does not apply now.
    Off,
    /// One that does not apply, with the light on it: it says why, and cannot be picked.
    LitOff,
}

/// What enter or a click on the bar comes to.
#[derive(Debug, PartialEq)]
pub enum Pick {
    /// Nothing is lit, or what is lit does not apply now. The bar stays.
    Nothing,
    /// The command has choices of its own: they are to be put on the strip.
    Choices(usize),
    /// A command that takes something waits in the input for it.
    Fill(String),
    /// This line is run.
    Run(String),
}

/// The bar while it is up: the sections, the one showing and the command lit in it, and how
/// far the strip is slid to the left under the window.
#[derive(Debug, PartialEq)]
pub struct Bar {
    groups: Vec<Group>,
    /// The section showing, and where the light was last left in each.
    sec: usize,
    pos: Vec<usize>,
    /// Whether a command is lit at all: none is until the mouse or a key says which.
    lit: bool,
    offset: usize,
    /// The letters typed to jump to a command, while they still find one, and when the last
    /// of them was typed.
    typed: String,
    typed_at: Option<Instant>,
    /// The commands that do not apply now, each with why, and what there is to say of the
    /// state of the others: both as the window last told it.
    off: Vec<(usize, String)>,
    state: Vec<(usize, String)>,
    choices: Option<Choices>,
}

impl Bar {
    /// The bar as it opens, on the commands run last (`recent`, the latest first) when there
    /// are any. Nothing is lit until the mouse moves or a key says what: where the mouse was
    /// left lying is not a choice.
    pub fn open(recent: &[usize]) -> Bar {
        let mut groups = Vec::new();
        if !recent.is_empty() {
            groups.push(Group { name: RECENT, key: '0', items: recent.to_vec() });
        }
        for (n, s) in sections().iter().enumerate() {
            let items = s.commands.iter().filter_map(|name| find(name)).collect();
            groups.push(Group { name: s.name, key: char::from_digit(n as u32 + 1, 10).unwrap_or('?'), items });
        }
        let pos = vec![0; groups.len()];
        Bar { groups, sec: 0, pos, lit: false, offset: 0, typed: String::new(), typed_at: None, off: Vec::new(), state: Vec::new(), choices: None }
    }

    /// The window says which commands do not apply now and why, and what state the others
    /// are in: each a place in `COMMANDS` and a few words.
    pub fn told(&mut self, off: Vec<(usize, String)>, state: Vec<(usize, String)>) {
        self.off = off;
        self.state = state;
    }

    fn why_off(&self, cmd: usize) -> Option<&str> {
        self.off.iter().find(|(i, _)| *i == cmd).map(|(_, why)| why.as_str())
    }

    /// The command lit; while its choices show, the command they are of.
    pub fn sel(&self) -> Option<usize> {
        match &self.choices {
            Some(ch) => Some(ch.cmd),
            None => self.lit.then(|| self.groups[self.sec].items[self.pos[self.sec]]),
        }
    }

    /// Where the bar stands, to tell whether the mouse moved anything: the section showing,
    /// what is lit, and how far the strip is slid.
    pub fn mark(&self) -> (usize, Option<usize>, usize) {
        (self.sec, self.cursor(), self.offset)
    }

    /// The name of the section showing.
    #[cfg(test)]
    pub fn section(&self) -> &'static str {
        self.groups[self.sec].name
    }

    /// While choices show: the command they are of, and the choice lit (none: the command itself).
    pub fn choosing(&self) -> Option<(usize, Option<&str>)> {
        let ch = self.choices.as_ref()?;
        Some((ch.cmd, ch.sel.checked_sub(1).and_then(|i| ch.items.get(i)).map(String::as_str)))
    }

    /// What stands on the strip, left to right: the commands of the section showing, each
    /// with a space either side and a mark if it has choices; or a command and its choices.
    fn labels(&self) -> Vec<String> {
        match &self.choices {
            Some(ch) => std::iter::once(commands()[ch.cmd].name).chain(ch.items.iter().map(String::as_str)).map(|l| format!(" {l} ")).collect(),
            None => {
                let label = |i: &usize| if offers(*i) { format!(" {}▾ ", commands()[*i].name) } else { format!(" {} ", commands()[*i].name) };
                self.groups[self.sec].items.iter().map(label).collect()
            }
        }
    }

    /// Which label has the light.
    fn cursor(&self) -> Option<usize> {
        match &self.choices {
            Some(ch) => Some(ch.sel),
            None => self.lit.then(|| self.pos[self.sec]),
        }
    }

    /// Light label `i` of the strip, sliding the strip just far enough to show it whole.
    fn light(&mut self, width: usize, i: usize) {
        match &mut self.choices {
            Some(ch) => ch.sel = i,
            None => {
                self.pos[self.sec] = i;
                self.lit = true;
            }
        }
        self.show(width, i);
    }

    /// Slide the strip just far enough to show label `i` whole, with a column to spare each
    /// side, where the edge marks that the strip runs on.
    fn show(&mut self, width: usize, i: usize) {
        let labels = self.labels();
        let Some(i) = (i < labels.len()).then_some(i) else { return };
        let (from, to) = columns_of(&labels, i);
        let whole = width_of(&labels);
        if whole <= width {
            self.offset = 0;
        } else if from < self.offset + 1 {
            self.offset = from.saturating_sub(1);
        } else if to + 1 > self.offset + width {
            self.offset = (to + 1).saturating_sub(width).min(whole - width);
        }
    }

    /// The pointer is at `col` of a bar `width` wide: what is under it is lit. A strip too
    /// long for the bar slides under it as the pointer crosses, so that the left edge shows
    /// its start and the right edge its end; one that fits holds still. False when the
    /// pointer is past the end of the strip, over nothing.
    pub fn point(&mut self, width: usize, col: usize) -> bool {
        if width == 0 {
            return false;
        }
        let col = col.min(width - 1);
        self.typed.clear();
        let labels = self.labels();
        let over = width_of(&labels).saturating_sub(width);
        self.offset = if width > 1 { over * col / (width - 1) } else { 0 };
        match label_at(&labels, self.offset + col) {
            Some(i) => {
                match &mut self.choices {
                    Some(ch) => ch.sel = i,
                    None => {
                        self.pos[self.sec] = i;
                        self.lit = true;
                    }
                }
                true
            }
            None => {
                // Off the end of the commands nothing is lit; a choice once lit stays so.
                if self.choices.is_none() {
                    self.lit = false;
                }
                false
            }
        }
    }

    /// Move the light one to the left or right from the keyboard. Among commands it passes
    /// over those that do not apply now, and at a section's end goes on into the next, round
    /// at the ends; among choices it goes round them.
    pub fn step(&mut self, width: usize, forward: bool) {
        self.typed.clear();
        if let Some(ch) = &self.choices {
            let n = ch.items.len() + 1;
            let next = if forward { (ch.sel + 1) % n } else { (ch.sel + n - 1) % n };
            return self.light(width, next);
        }
        // Every place on the bar in the order the arrows cross it.
        let places: Vec<(usize, usize)> = self.groups.iter().enumerate().flat_map(|(g, group)| (0..group.items.len()).map(move |p| (g, p))).collect();
        let n = places.len();
        let Some(first) = places.iter().position(|(g, _)| *g == self.sec) else { return };
        let here = first + self.pos[self.sec];
        let start = match (self.lit, forward) {
            (true, true) => here + 1,
            (true, false) => here + n - 1,
            // Nothing lit yet: into the section showing, from the end the arrow comes from.
            (false, true) => first,
            (false, false) => first + self.groups[self.sec].items.len() - 1,
        };
        for k in 0..n {
            let (g, p) = places[if forward { (start + k) % n } else { (start + n - k) % n }];
            if self.why_off(self.groups[g].items[p]).is_none() {
                self.enter(g);
                return self.light(width, p);
            }
        }
    }

    /// Show section `g`, the strip back at its start.
    fn enter(&mut self, g: usize) {
        if g != self.sec {
            self.sec = g;
            self.offset = 0;
        }
    }

    /// Go to the section before or after the one showing, round at the ends.
    pub fn turn(&mut self, width: usize, forward: bool) {
        let n = self.groups.len();
        self.show_section(width, if forward { (self.sec + 1) % n } else { (self.sec + n - 1) % n });
    }

    /// Show section `g`, with the light where it was last left there, or on the next command
    /// after it that applies now.
    pub fn show_section(&mut self, width: usize, g: usize) {
        if g >= self.groups.len() {
            return;
        }
        self.choices = None;
        self.typed.clear();
        self.enter(g);
        let items = &self.groups[g].items;
        let n = items.len();
        let p = (0..n).map(|k| (self.pos[g] + k) % n).find(|p| self.why_off(items[*p]).is_none()).unwrap_or(self.pos[g]);
        self.light(width, p);
    }

    /// Light command `i` in the section it belongs to.
    fn go(&mut self, width: usize, i: usize) {
        let home = self.groups.iter().enumerate().filter(|(_, g)| g.key != '0').find_map(|(g, group)| Some((g, group.items.iter().position(|c| *c == i)?)));
        if let Some((g, p)) = home {
            self.enter(g);
            self.light(width, p);
        }
    }

    /// The commands in the order letters walk them: section by section, as they stand.
    fn order(&self) -> Vec<usize> {
        self.groups.iter().filter(|g| g.key != '0').flat_map(|g| g.items.iter().copied()).collect()
    }

    /// What letters are matched against: of each command, or of each label while choices
    /// show, its name and everything said of it, in small letters.
    fn keys(&self) -> Vec<(String, String)> {
        match &self.choices {
            Some(ch) => {
                let bare = commands()[ch.cmd].name[1..].to_string();
                std::iter::once(bare).chain(ch.items.iter().map(|v| v.to_lowercase())).map(|name| (name.clone(), name)).collect()
            }
            None => self
                .order()
                .into_iter()
                .map(|i| {
                    let c = &commands()[i];
                    (c.name[1..].to_string(), format!("{} {} {}", &c.name[1..], c.args, c.does).to_lowercase())
                })
                .collect(),
        }
    }

    /// A letter or a digit was typed: jump to what it means. Letters that go on spelling the
    /// start of a name narrow to it (`c`, `o`, `m` is /compact); where no name starts so,
    /// they are looked for at the start of the words that say what each command takes and
    /// does (`t`, `o`, `k` finds the tokens of /stats), and from three letters on anywhere in
    /// a name (`n`, `o`, `d` is in /kubenodes). A letter that finds nothing that way, or
    /// one typed after a pause, is a first letter again, and the same first letter again
    /// walks through the commands that start with it; a letter no command starts with
    /// walks those with a word that does. A digit counts as a letter where it spells on
    /// a name that has one, and is otherwise the section it numbers. False says the key
    /// was not for the bar.
    pub fn jump(&mut self, width: usize, letter: char, now: Instant) -> bool {
        let letter = letter.to_ascii_lowercase();
        let keys = self.keys();
        let spelling = !self.typed.is_empty() && self.typed_at.is_some_and(|at| now.duration_since(at) < SPELLING);
        if spelling {
            let longer = format!("{}{letter}", self.typed);
            let again = self.typed.chars().eq([letter]);
            let found = keys
                .iter()
                .position(|k| k.0.starts_with(&longer))
                .or_else(|| if again { None } else { search(&keys, &longer).first().copied() })
                .or_else(|| fuzzy(&keys, &longer));
            if let Some(k) = found {
                self.typed = longer;
                self.typed_at = Some(now);
                self.land(width, k);
                return true;
            }
        }
        if letter.is_ascii_digit() {
            // Among choices a digit that spells nothing is nothing, and is not typed either.
            if self.choices.is_some() {
                return true;
            }
            let Some(g) = self.groups.iter().position(|g| g.key == letter) else { return false };
            self.show_section(width, g);
            return true;
        }
        if !letter.is_ascii_lowercase() {
            return false;
        }
        self.typed_at = Some(now);
        let mut starting: Vec<usize> = (0..keys.len()).filter(|k| keys[*k].0.starts_with(letter)).collect();
        if starting.is_empty() {
            starting = search(&keys, &letter.to_string());
        }
        if starting.is_empty() {
            self.typed.clear();
            return true;
        }
        // From the one lit to the next found the same way; from anywhere else, to the first.
        let here = match &self.choices {
            Some(ch) => Some(ch.sel),
            None => self.sel().and_then(|sel| self.order().iter().position(|i| *i == sel)),
        };
        let at = here.and_then(|here| starting.iter().position(|k| *k == here));
        let next = starting[at.map_or(0, |at| (at + 1) % starting.len())];
        self.typed = letter.to_string();
        self.land(width, next);
        true
    }

    /// Light what `keys()` has at `k`.
    fn land(&mut self, width: usize, k: usize) {
        if self.choices.is_some() {
            self.light(width, k);
        } else if let Some(i) = self.order().get(k).copied() {
            self.go(width, i);
        }
    }

    /// Put the choices of command `cmd` on the strip, the one in force lit, or the command
    /// itself when none is. `waiting` says they have been asked for and will come.
    pub fn choose(&mut self, width: usize, cmd: usize, items: Vec<String>, current: Option<String>, waiting: bool) {
        let sel = current.as_ref().and_then(|c| items.iter().position(|v| v == c)).map_or(0, |at| at + 1);
        self.choices = Some(Choices { cmd, items, sel, current, waiting });
        self.typed.clear();
        self.offset = 0;
        self.show(width, sel);
    }

    /// The choices waited for have come. Only if they are still wanted, and the light has
    /// not moved off the command meanwhile, does it go to the one in force.
    pub fn arrived(&mut self, width: usize, cmd: usize, items: Vec<String>) {
        let Some(ch) = self.choices.as_mut().filter(|ch| ch.cmd == cmd && ch.waiting) else { return };
        ch.waiting = false;
        ch.items = items;
        if ch.sel == 0 {
            ch.sel = ch.current.as_ref().and_then(|c| ch.items.iter().position(|v| v == c)).map_or(0, |at| at + 1);
        }
        let sel = ch.sel.min(ch.items.len());
        ch.sel = sel;
        self.show(width, sel);
    }

    /// Go back from the choices to the commands. False when the commands were showing already.
    pub fn back(&mut self, width: usize) -> bool {
        if self.choices.take().is_none() {
            return false;
        }
        self.typed.clear();
        self.offset = 0;
        self.show(width, self.pos[self.sec]);
        true
    }

    /// What enter, or a click on what is lit, comes to.
    pub fn picked(&self) -> Pick {
        if let Some(ch) = &self.choices {
            let c = &commands()[ch.cmd];
            return match ch.sel.checked_sub(1).and_then(|i| ch.items.get(i)) {
                Some(value) => Pick::Run(format!("{} {value}", c.name)),
                None => fills(c).map_or_else(|| Pick::Run(c.name.to_string()), Pick::Fill),
            };
        }
        let Some(i) = self.sel() else { return Pick::Nothing };
        if self.why_off(i).is_some() {
            Pick::Nothing
        } else if offers(i) {
            Pick::Choices(i)
        } else if WINDOWS.contains(&commands()[i].name) {
            Pick::Run(commands()[i].name.to_string())
        } else {
            fills(&commands()[i]).map_or_else(|| Pick::Run(commands()[i].name.to_string()), Pick::Fill)
        }
    }

    /// Whether there is more of the strip out of sight to the left, and to the right, of a
    /// bar `width` wide.
    pub fn more(&self, width: usize) -> (bool, bool) {
        (self.offset > 0, self.offset + width < width_of(&self.labels()))
    }

    /// What shows in a bar `width` wide: pieces of text left to right, each with how it looks.
    pub fn pieces(&self, width: usize) -> Vec<(String, Look)> {
        let (lo, hi) = (self.offset, self.offset + width);
        let cursor = self.cursor();
        let mut out = Vec::new();
        let mut from = 0;
        for (i, label) in self.labels().iter().enumerate() {
            let to = from + label.chars().count();
            if to > lo && from < hi {
                // By characters, not bytes: a name need not be plain ASCII.
                let (skip, drop) = (lo.saturating_sub(from), to.saturating_sub(hi));
                let cut: String = label.chars().skip(skip).take(to - from - skip - drop).collect();
                let off = self.choices.is_none() && self.why_off(self.groups[self.sec].items[i]).is_some();
                out.push((
                    cut,
                    match (cursor == Some(i), off) {
                        (true, false) => Look::Lit,
                        (true, true) => Look::LitOff,
                        (false, true) => Look::Off,
                        (false, false) => Look::Plain,
                    },
                ));
            }
            from = to;
        }
        out
    }

    /// The sections as they stand on the bar's frame, in `room` columns: the text of each,
    /// which section it is, and whether it is the one showing. With the digit that goes to
    /// each where there is room for that, without where there is not, and only the one
    /// showing where there is not room for them all.
    pub fn tabs(&self, room: usize) -> Vec<(String, usize, bool)> {
        let numbered: Vec<String> = self.groups.iter().map(|g| format!(" {} {} ", g.key, g.name)).collect();
        let named: Vec<String> = self.groups.iter().map(|g| format!(" {} ", g.name)).collect();
        for form in [numbered, named] {
            if width_of(&form) <= room {
                return form.into_iter().enumerate().map(|(g, text)| (text, g, g == self.sec)).collect();
            }
        }
        let only = format!(" {} ", self.groups[self.sec].name);
        if only.chars().count() <= room { vec![(only, self.sec, true)] } else { Vec::new() }
    }

    /// What is lit, said in full for the line under the strip: a command with what it does,
    /// the state it is in, and why not if it does not apply now; a choice as the line it
    /// would run.
    pub fn about(&self) -> Option<String> {
        if let Some(ch) = &self.choices {
            let c = &commands()[ch.cmd];
            return Some(match ch.sel.checked_sub(1).and_then(|i| ch.items.get(i)) {
                Some(value) if ch.current.as_ref() == Some(value) => format!("{} {value} · in use now", c.name),
                Some(value) => format!("{} {value}", c.name),
                None if ch.waiting => format!("{} · asking for the choices…", said(c)),
                None => said(c),
            });
        }
        let i = self.sel()?;
        let mut out = said(&commands()[i]);
        if let Some((_, state)) = self.state.iter().find(|(s, _)| *s == i) {
            out.push_str(&format!(" · {state}"));
        }
        if let Some(why) = self.why_off(i) {
            out.push_str(&format!(" · not now: {why}"));
        } else if offers(i) {
            out.push_str(" · enter for the choices");
        }
        Some(out)
    }

    /// What the keys do where the bar now is, for the end of the line under the strip.
    pub fn keys_hint(&self) -> &'static str {
        if self.choices.is_some() { "←→ choices · enter picks · esc back" } else { "↑↓ sections · ←→ commands · enter picks" }
    }
}

/// What picking `c` puts in the input instead of running it: a command that
/// takes something, whether it must (`/goal`) or may (`/memory`), waits in
/// the input for it to be typed and for enter. One that takes nothing runs.
pub fn fills(c: &Cmd) -> Option<String> {
    (!c.args.is_empty()).then(|| format!("{} ", c.name))
}

/// The always-there mark on the input's frame that the bar slides out of:
/// what it says while the bar is away, and while it is up.
pub const TAB_IDLE: &str = " ◆ super ";
pub const TAB_ACTIVE: &str = " ◆ SUPER ";

/// How long the bar takes to slide out of its tab.
pub const SLIDE: Duration = Duration::from_millis(180);

/// How far out the bar is, from 0 to 1, `since` it began to slide: quick at
/// first and easing in to rest.
pub fn slid(since: Duration, whole: Duration) -> f64 {
    if whole.is_zero() || since >= whole {
        return 1.0;
    }
    let left = 1.0 - since.as_secs_f64() / whole.as_secs_f64();
    1.0 - left * left * left
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_key_held_down_is_told_from_a_key_tapped_twice() {
        let t0 = Instant::now();
        // Held: the press, the keyboard's wait, then the repeats one close behind another.
        let mut s = Slashes::default();
        s.seen(t0);
        assert!(!s.repeating(), "the press");
        s.seen(t0 + 500 * MS);
        assert!(!s.repeating(), "the first repeat comes after the wait, and could be a second tap");
        s.seen(t0 + 530 * MS);
        assert!(s.repeating(), "the next, right behind it, cannot be");
        s.seen(t0 + 560 * MS);
        assert!(s.repeating());
        // Tapped twice, as fast as fingers go, and again later.
        let mut s = Slashes::default();
        s.seen(t0);
        s.seen(t0 + 130 * MS);
        assert!(!s.repeating());
        s.seen(t0 + 900 * MS);
        assert!(!s.repeating());
        // With another key between them two slashes are typing, however fast.
        let mut s = Slashes::default();
        s.seen(t0);
        s.other();
        s.seen(t0 + 20 * MS);
        assert!(!s.repeating());
    }

    #[test]
    fn a_key_still_down_when_the_bar_closes_types_nothing() {
        let t0 = Instant::now();
        let mut s = Slashes::default();
        s.seen(t0);
        s.closed(t0 + 20 * MS);
        assert!(s.seen(t0 + 50 * MS) && s.seen(t0 + 80 * MS), "the repeats are thrown away");
        assert!(!s.seen(t0 + 600 * MS), "a slash after the key came up is a slash");
        assert!(!s.seen(t0 + 610 * MS), "and so is what follows it");
        // Closed with the key long since up: nothing to throw away.
        let mut s = Slashes::default();
        s.seen(t0);
        s.closed(t0 + 2000 * MS);
        assert!(!s.seen(t0 + 2010 * MS));
    }

    fn shown(bar: &Bar, width: usize) -> String {
        bar.pieces(width).into_iter().map(|(text, _)| text).collect()
    }

    fn lit(bar: &Bar, width: usize) -> Vec<String> {
        bar.pieces(width).into_iter().filter(|(_, look)| *look == Look::Lit).map(|(text, _)| text).collect()
    }

    fn name(bar: &Bar) -> &'static str {
        COMMANDS[bar.sel().unwrap()].name
    }

    fn at(name: &str) -> usize {
        find(name).unwrap()
    }

    #[test]
    fn every_command_stands_in_one_section() {
        for c in COMMANDS {
            let homes = SECTIONS.iter().filter(|s| s.commands.contains(&c.name)).count();
            assert_eq!(homes, 1, "{} is in {homes} sections", c.name);
            assert!(c.name.as_bytes()[1].is_ascii_lowercase(), "{} starts with a letter to jump to", c.name);
        }
        let listed: usize = SECTIONS.iter().map(|s| s.commands.len()).sum();
        assert_eq!(listed, COMMANDS.len(), "and no section names a command that is not one");
        assert!(SECTIONS.len() <= 9, "a digit goes to each");
        for name in CHOOSERS {
            assert!(fills(&COMMANDS[at(name)]).is_some(), "{name} can be told its choice by hand too");
        }
        // Each section fits a window of the usual width, so that nothing in it is out of sight.
        // Session is the longest of them: with /clearsession, /ssh and /resend in it, that is
        // the width it needs.
        for (g, s) in SECTIONS.iter().enumerate() {
            let mut bar = Bar::open(&[]);
            bar.show_section(94, g);
            assert_eq!(bar.more(94), (false, false), "{}", s.name);
        }
    }

    #[test]
    fn the_pointer_lights_what_is_under_it() {
        let width = 100;
        let mut bar = Bar::open(&[]);
        assert_eq!((bar.sel(), lit(&bar, width).len()), (None, 0), "nothing is lit until the pointer or a key says so");
        assert_eq!(shown(&bar, width), " /goal  /continue  /pause  /budget  /cleargoal  /agents  /back ");
        assert_eq!(bar.more(width), (false, false));
        // A strip that fits holds still under the pointer.
        assert!(bar.point(width, 0));
        assert_eq!(lit(&bar, width), vec![" /goal "]);
        assert!(bar.point(width, 8));
        assert_eq!(lit(&bar, width), vec![" /continue "]);
        assert!(bar.point(width, 62));
        assert_eq!(name(&bar), "/back");
        assert!(shown(&bar, width).starts_with(" /goal "));
        // Past its end the pointer is over nothing, and nothing is lit.
        assert!(!bar.point(width, 63) && !bar.point(width, 500));
        assert_eq!((bar.sel(), bar.picked()), (None, Pick::Nothing));
        bar.point(0, 3); // no room at all: nothing to do, and nothing to divide by
        assert!(bar.point(1, 0));

        // One too long for the bar slides under the pointer, so that one pass crosses it all.
        let width = 40;
        let mut bar = Bar::open(&[]);
        assert_eq!(bar.more(width), (false, true), "there is more to the right, and it is said");
        bar.point(width, width - 1);
        assert_eq!((name(&bar), bar.more(width)), ("/back", (true, false)));
        assert!(shown(&bar, width).ends_with(" /back "));
        let mut seen = std::collections::BTreeSet::new();
        let mut before = None;
        for col in 0..width {
            bar.point(width, col);
            assert_eq!(shown(&bar, width).chars().count(), width, "column {col}");
            assert_eq!(lit(&bar, width).len(), 1, "column {col}");
            let sel = bar.mark().1;
            assert!(sel >= before, "the light only ever moves right: column {col}");
            before = sel;
            seen.insert(sel);
        }
        assert_eq!(seen.len(), SECTIONS[0].commands.len());
    }

    #[test]
    fn left_and_right_walk_the_commands_through_every_section() {
        let width = 40;
        let mut bar = Bar::open(&[]);
        let mut walked = Vec::new();
        for _ in 0..COMMANDS.len() {
            bar.step(width, true);
            let whole = bar.pieces(width).into_iter().find(|(_, look)| *look == Look::Lit).unwrap().0;
            assert!(whole.starts_with(&format!(" {}", name(&bar))) && whole.ends_with(' '), "the lit command shows whole: {whole:?}");
            walked.push(name(&bar));
        }
        let listed: Vec<&str> = SECTIONS.iter().flat_map(|s| s.commands.iter().copied()).collect();
        assert_eq!(walked, listed, "each section in turn, as it stands");
        assert_eq!(bar.section(), "System");
        bar.step(width, true);
        assert_eq!((name(&bar), bar.section()), ("/goal", "Goal"), "round to the start");
        bar.step(width, false);
        assert_eq!((name(&bar), bar.section()), ("/help", "System"), "and back round to the end");
        // With nothing lit yet, left comes in at the end of the section showing.
        let mut bar = Bar::open(&[]);
        bar.step(width, false);
        assert_eq!(name(&bar), "/back");

        // What does not apply now is passed over, shown dim, and cannot be picked.
        let mut bar = Bar::open(&[]);
        bar.told(vec![(at("/back"), "only inside a subagent".into()), (at("/goal"), "for the test".into())], vec![(at("/auto"), "on now".into())]);
        bar.step(width, true);
        assert_eq!(name(&bar), "/continue", "the first that applies");
        bar.step(width, false);
        assert_eq!((name(&bar), bar.section()), ("/help", "System"));
        bar.step(width, true);
        for _ in 0..4 {
            bar.step(width, true);
        }
        assert_eq!(name(&bar), "/agents");
        bar.step(width, true);
        assert_eq!((name(&bar), bar.section()), ("/new", "Session"), "past /back and on into the next section");
        // The pointer can still rest on it, to be told why not.
        bar.show_section(100, 0);
        assert!(bar.point(100, 62));
        assert_eq!(bar.about().as_deref(), Some("/back · return from a subagent · not now: only inside a subagent"));
        assert_eq!(bar.picked(), Pick::Nothing);
        assert_eq!(bar.pieces(100).last().unwrap(), &(" /back ".to_string(), Look::LitOff));
        assert_eq!(bar.pieces(100).first().unwrap(), &(" /goal ".to_string(), Look::Off));
        // And the state a command is in is said after what it does.
        bar.jump(100, 'a', Instant::now());
        bar.jump(100, 'u', Instant::now());
        assert_eq!(bar.about().as_deref(), Some("/auto · run tools without asking · on now"));
        assert_eq!(Bar::open(&[]).about(), None);
    }

    #[test]
    fn up_and_down_and_the_digits_go_from_section_to_section() {
        let width = 86;
        let mut bar = Bar::open(&[]);
        assert_eq!(bar.section(), "Goal");
        bar.turn(width, true);
        assert_eq!((bar.section(), name(&bar)), ("Session", "/new"), "the section's first command is lit");
        assert_eq!(shown(&bar, 100), " /new  /clear  /clearsession  /sessions  /resume  /title  /cd  /ssh  /compact  /resend  /quit ");
        bar.step(width, true);
        bar.turn(width, false);
        assert_eq!((bar.section(), name(&bar)), ("Goal", "/goal"));
        bar.turn(width, true);
        assert_eq!(name(&bar), "/clear", "each section remembers where the light was left");
        bar.turn(width, false);
        bar.turn(width, false);
        assert_eq!(bar.section(), "System", "round at the ends");
        bar.turn(width, true);
        assert_eq!(bar.section(), "Goal");
        // A digit goes straight to the section it numbers.
        let now = Instant::now();
        assert!(bar.jump(width, '5', now));
        assert_eq!((bar.section(), name(&bar)), ("View", "/panel"));
        assert_eq!(shown(&bar, width), " /panel  /files  /theme▾  /phone ", "a command with choices of its own is marked");
        assert!(bar.jump(width, '2', now));
        assert_eq!(name(&bar), "/clear");
        assert!(!bar.jump(width, '9', now) && !bar.jump(width, '0', now), "no such section: the digit was not for the bar");
        assert!(!bar.jump(width, '-', now));
        // A section whose remembered command no longer applies lights the next that does.
        bar.told(vec![(at("/clear"), "for the test".into())], Vec::new());
        bar.show_section(width, 0);
        bar.show_section(width, 1);
        assert_eq!(name(&bar), "/clearsession", "the one told off is skipped for the next that applies");

        // The sections stand on the frame: numbered where there is room, named where there is
        // not, and only the one showing where there is not room for them all.
        let bar = Bar::open(&[]);
        let texts = |room| bar.tabs(room).into_iter().map(|(text, ..)| text).collect::<Vec<_>>().concat();
        assert_eq!(texts(200), " 1 Goal  2 Session  3 Model  4 Memory  5 View  6 Inspect  7 System ");
        assert_eq!(texts(60), " Goal  Session  Model  Memory  View  Inspect  System ");
        assert_eq!(bar.tabs(60)[0], (" Goal ".to_string(), 0, true));
        assert_eq!(bar.tabs(60)[1], (" Session ".to_string(), 1, false));
        assert_eq!((texts(10), texts(3)), (" Goal ".to_string(), String::new()));
    }

    #[test]
    fn the_commands_run_last_come_first() {
        let width = 80;
        let mut recent = Vec::new();
        for name in ["/trace", "/panel", "/nosuch", "/trace", "/goal"] {
            ran(&mut recent, name);
        }
        assert_eq!(recent, vec![at("/goal"), at("/trace"), at("/panel")], "the latest first, each once");
        for c in COMMANDS {
            ran(&mut recent, c.name);
        }
        assert_eq!(recent.len(), RECENT_KEPT);

        let mut bar = Bar::open(&[at("/trace"), at("/panel")]);
        assert_eq!((bar.section(), bar.sel()), ("Recent", None), "it opens on them, with nothing lit");
        assert_eq!(shown(&bar, width), " /trace  /panel ");
        assert_eq!(bar.tabs(200)[0].0, " 0 Recent ");
        bar.step(width, true);
        assert_eq!(name(&bar), "/trace");
        assert_eq!(bar.picked(), Pick::Run("/trace".into()));
        bar.step(width, true);
        bar.step(width, true);
        assert_eq!((bar.section(), name(&bar)), ("Goal", "/goal"), "and the arrows go on into the sections");
        // The digits number the sections the same with or without it; a letter lands in a
        // command's own section.
        let now = Instant::now();
        assert!(bar.jump(width, '5', now));
        assert_eq!(bar.section(), "View");
        assert!(bar.jump(width, '0', now));
        assert_eq!(bar.section(), "Recent");
        bar.jump(width, 't', now);
        bar.jump(width, 'r', now);
        assert_eq!((bar.section(), name(&bar)), ("Inspect", "/trace"));
    }

    #[test]
    fn letters_jump_to_what_they_spell_or_find() {
        let width = 40;
        let now = Instant::now();
        let mut bar = Bar::open(&[]);
        bar.jump(width, 'c', now);
        assert_eq!((name(&bar), lit(&bar, width)), ("/continue", vec![" /continue ".to_string()]), "the first of them, and in view");
        // The same letter again walks through them, section by section, and comes back round.
        let mut walked = vec![name(&bar)];
        for _ in 0..5 {
            bar.jump(width, 'c', now);
            walked.push(name(&bar));
        }
        assert_eq!(walked, vec!["/continue", "/cleargoal", "/clear", "/clearsession", "/cd", "/compact"]);
        assert_eq!(bar.section(), "Session", "the section showing follows the light");
        bar.jump(width, 'c', now);
        assert_eq!(name(&bar), "/config", "the walk goes on into the sections after");
        // Letters that spell on narrow to a name.
        let mut bar = Bar::open(&[]);
        for (letter, lands) in [('c', "/continue"), ('o', "/continue"), ('m', "/compact")] {
            bar.jump(width, letter, now);
            assert_eq!(name(&bar), lands, "after {letter}");
        }
        // From three letters on they are looked for anywhere in a name, together.
        let mut found = Bar::open(&[]);
        for letter in "nod".chars() {
            found.jump(width, letter, now);
        }
        assert_eq!(name(&found), "/kubenodes", "nod is in the middle of it");
        let at = fuzzy(&found.keys(), "monrest").expect("in the middle of daemonrestart");
        assert_eq!(found.keys()[at].0, "daemonrestart");
        assert_eq!(fuzzy(&found.keys(), "od"), None, "two letters are in too many names to mean one");
        assert_eq!(fuzzy(&found.keys(), "kbn"), None, "and letters scattered through a name do not find it");
        // One that neither spells on nor finds anything is a first letter again.
        bar.jump(width, 't', now);
        assert_eq!(name(&bar), "/title");
        bar.jump(width, 'K', now);
        assert_eq!(name(&bar), "/kubenodes", "capitals count as their letter");
        bar.jump(width, 'e', now);
        assert_eq!(name(&bar), "/keys");
        // Where no name starts so, the letters are looked for at the start of the words that
        // say what each command takes and does.
        let mut bar = Bar::open(&[]);
        for (letter, lands) in [('t', "/title"), ('o', "/goal"), ('k', "/stats")] {
            bar.jump(width, letter, now);
            assert_eq!(name(&bar), lands, "after {letter}");
        }
        // No command starts with e: the ones with a word that does are walked instead —
        // /quit (leave; **exit**), /files (its **e**xplorer), /logs — in section order,
        // each fresh bar starting back at the first.
        let mut bar = Bar::open(&[]);
        for (letter, lands) in [('e', "/quit"), ('e', "/files"), ('e', "/logs")] {
            bar.jump(width, letter, now);
            assert_eq!(name(&bar), lands, "after {letter}");
        }
        let mut bar = Bar::open(&[]);
        bar.jump(width, 'e', now);
        bar.jump(width, 'e', now);
        assert_eq!(name(&bar), "/files", "the same letter again goes to the next it finds");
        // Two first letters one after the other are two jumps, though `al` is in /goal.
        let mut bar = Bar::open(&[]);
        bar.jump(width, 'a', now);
        bar.jump(width, 'l', now);
        assert_eq!(name(&bar), "/logs");
        // A letter that finds nothing at all leaves the light where it is, and is not typed.
        let mut bar = Bar::open(&[]);
        bar.jump(width, 'g', now);
        assert!(bar.jump(width, 'x', now));
        assert_eq!(name(&bar), "/goal");
        // The mouse or an arrow starts the spelling afresh.
        let mut bar = Bar::open(&[]);
        bar.jump(width, 'c', now);
        bar.step(width, true);
        bar.jump(width, 'o', now);
        assert_ne!(name(&bar), "/continue", "o is no longer the second letter of anything");
        // A digit spells on where a name has one, and is otherwise a section's number or nothing.
        let mut bar = Bar::open(&[]);
        assert!(bar.jump(width, 'k', now) && bar.jump(width, 'u', now));
        assert_eq!((name(&bar), lit(&bar, width)), ("/kubenodes", vec![" /kubenodes ".to_string()]));
        for letter in "bec".chars() {
            bar.jump(width, letter, now);
        }
        assert_eq!(name(&bar), "/kubeconfig", "spelled on past what the two share");
        assert!(!bar.jump(width, '9', now));
        // After a pause the spelling starts afresh: t, then h, is /help and not /theme.
        let mut bar = Bar::open(&[]);
        bar.jump(width, 't', now);
        bar.jump(width, 'h', now + SPELLING / 2);
        assert_eq!(name(&bar), "/theme", "typed together they spell on");
        let mut bar = Bar::open(&[]);
        bar.jump(width, 't', now);
        bar.jump(width, 'h', now + SPELLING * 2);
        assert_eq!(name(&bar), "/help");
        // And the same letter after a pause still walks on instead of going back to the first.
        let mut bar = Bar::open(&[]);
        bar.jump(width, 'c', now);
        bar.jump(width, 'c', now + SPELLING * 2);
        assert_eq!(name(&bar), "/cleargoal");
    }

    #[test]
    fn a_command_with_choices_puts_them_on_the_strip() {
        let width = 60;
        let now = Instant::now();
        let theme = at("/theme");
        let mut bar = Bar::open(&[]);
        bar.jump(width, 't', now);
        bar.jump(width, 'h', now);
        assert!(bar.about().unwrap().ends_with(" · enter for the choices"));
        assert_eq!(bar.picked(), Pick::Choices(theme), "enter asks for its choices instead of running it");
        assert_eq!(bar.choosing(), None);
        // The command itself stands first, then its choices, with the one in force lit.
        bar.choose(width, theme, vec!["terminal".into(), "dark".into(), "light".into()], Some("dark".into()), false);
        assert_eq!(shown(&bar, width), " /theme  terminal  dark  light ");
        assert_eq!((bar.choosing(), lit(&bar, width)), (Some((theme, Some("dark"))), vec![" dark ".to_string()]));
        assert_eq!(bar.about().as_deref(), Some("/theme dark · in use now"));
        bar.step(width, true);
        assert_eq!(bar.about().as_deref(), Some("/theme light"));
        assert_eq!(bar.picked(), Pick::Run("/theme light".into()));
        // Round the end to the command itself: picked, it waits in the input to be told by hand.
        bar.step(width, true);
        assert_eq!(bar.choosing(), Some((theme, None)));
        assert_eq!(bar.about().as_deref(), Some("/theme [name] · choose a colour theme"));
        assert_eq!(bar.picked(), Pick::Fill("/theme ".into()));
        // Letters jump among the choices; a digit that spells nothing is nothing, and stays.
        bar.jump(width, 't', now);
        assert_eq!(bar.choosing(), Some((theme, Some("terminal"))));
        bar.jump(width, 'l', now);
        assert_eq!(bar.choosing(), Some((theme, Some("light"))));
        assert!(bar.jump(width, '5', now));
        assert_eq!(bar.choosing(), Some((theme, Some("light"))));
        assert!(bar.point(width, 9));
        assert_eq!(bar.choosing(), Some((theme, Some("terminal"))), "and so does the pointer");
        assert!(!bar.point(width, 50));
        assert_eq!(bar.choosing(), Some((theme, Some("terminal"))), "off the end, the choice lit stays lit");
        // Back to the commands, where the light was.
        assert!(bar.back(width));
        assert_eq!((bar.choosing(), name(&bar), bar.section()), (None, "/theme", "View"));
        assert!(!bar.back(width), "there is nothing further back");

        // Choices that have to be asked for are waited for, and come with the one in force lit.
        let model = at("/model");
        let mut bar = Bar::open(&[]);
        bar.choose(width, model, Vec::new(), Some("openai/gpt-5".into()), true);
        assert!(bar.about().unwrap().ends_with("asking for the choices…"));
        bar.arrived(width, at("/theme"), vec!["no".into()]);
        assert_eq!(shown(&bar, width), " /model ", "another command's choices are not these");
        bar.arrived(width, model, vec!["anthropic/claude-opus".into(), "openai/gpt-5".into()]);
        assert_eq!(bar.about().as_deref(), Some("/model openai/gpt-5 · in use now"));
        // Letters find a word inside a choice, as well as its start.
        bar.jump(width, 'c', now);
        bar.jump(width, 'l', now);
        assert_eq!(bar.picked(), Pick::Run("/model anthropic/claude-opus".into()));
        // A long strip of them slides to keep the lit one in view.
        let many: Vec<String> = (0..40).map(|n| format!("local/model-{n}")).collect();
        bar.choose(width, model, many, Some("local/model-30".into()), false);
        assert_eq!(lit(&bar, width), vec![" local/model-30 ".to_string()]);
        assert_eq!(bar.more(width), (true, true));
        // Going to another section leaves the choices.
        bar.show_section(width, 0);
        assert_eq!((bar.choosing(), bar.section()), (None, "Goal"));
    }

    #[test]
    fn a_command_that_takes_something_waits_in_the_input() {
        let by = |name: &str| COMMANDS.iter().find(|c| c.name == name).unwrap();
        assert_eq!(fills(by("/goal")).as_deref(), Some("/goal "));
        assert_eq!(fills(by("/memory")).as_deref(), Some("/memory "), "a query may follow: there has to be somewhere to type it");
        assert_eq!(fills(by("/trace")), None, "it takes nothing: it runs");
    }

    #[test]
    fn the_bar_slides_out_quickly_and_comes_to_rest() {
        assert_eq!(slid(Duration::ZERO, SLIDE), 0.0);
        assert_eq!(slid(SLIDE, SLIDE), 1.0);
        assert_eq!(slid(SLIDE * 3, SLIDE), 1.0);
        assert_eq!(slid(Duration::ZERO, Duration::ZERO), 1.0, "no slide at all is all the way out");
        let (third, two) = (slid(SLIDE / 3, SLIDE), slid(SLIDE * 2 / 3, SLIDE));
        assert!(third > 0.5 && two > third && two < 1.0, "most of the way in the first third: {third} {two}");
    }
}
