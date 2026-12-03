//! The quick bar: a strip of the slash commands that pops up above the input
//! when `/` is held down. The mouse runs left and right across it, the
//! command under the pointer lights up, a click runs it.

use super::complete::{COMMANDS, Cmd};

/// Whether a `/` typed now is the key being held: it follows a `/` that is
/// all there is in the input. A held key repeats, in every terminal, and no
/// command starts with two slashes.
pub fn held(input: &str) -> bool {
    input == "/"
}

/// How wide a command is on the strip: its name with a space each side.
fn label_width(c: &Cmd) -> usize {
    c.name.len() + 2
}

/// The whole strip's width, every command side by side.
pub fn strip_width() -> usize {
    COMMANDS.iter().map(label_width).sum()
}

/// The command at column `at` of the strip; past its end, the last one.
fn command_at(at: usize) -> usize {
    let mut end = 0;
    for (i, c) in COMMANDS.iter().enumerate() {
        end += label_width(c);
        if at < end {
            return i;
        }
    }
    COMMANDS.len() - 1
}

/// The columns of the strip command `i` takes: from, and up to but not including.
fn columns_of(i: usize) -> (usize, usize) {
    let from: usize = COMMANDS[..i].iter().map(label_width).sum();
    (from, from + label_width(&COMMANDS[i]))
}

/// The bar while it is up: the command lit, and how far the strip is slid to
/// the left under the window.
#[derive(Debug, PartialEq)]
pub struct Bar {
    pub sel: Option<usize>,
    offset: usize,
    /// The letters typed to jump to a command, while they still spell the start of one.
    typed: String,
}

impl Bar {
    /// The bar as it opens `width` columns wide, with the pointer at `col` if it is known.
    pub fn open(width: usize, col: Option<usize>) -> Bar {
        let mut bar = Bar { sel: None, offset: 0, typed: String::new() };
        if let Some(col) = col {
            bar.point(width, col);
        }
        bar
    }

    /// The pointer is at `col` of a bar `width` wide. A strip too long for
    /// the bar slides under it as the pointer crosses, so that the left edge
    /// shows its start and the right edge its end, and the command under the
    /// pointer is the one lit.
    pub fn point(&mut self, width: usize, col: usize) {
        if width == 0 {
            return;
        }
        let col = col.min(width - 1);
        self.typed.clear();
        let over = strip_width().saturating_sub(width);
        self.offset = if width > 1 { over * col / (width - 1) } else { 0 };
        self.sel = Some(command_at(self.offset + col));
    }

    /// Move the light one command left or right from the keyboard, going
    /// round at the ends, and slide the strip just far enough to show it.
    pub fn step(&mut self, width: usize, forward: bool) {
        let n = COMMANDS.len();
        let next = match (self.sel, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        self.typed.clear();
        self.go(width, next);
    }

    /// Light command `i`, sliding the strip just far enough to show it whole.
    fn go(&mut self, width: usize, i: usize) {
        self.sel = Some(i);
        let (from, to) = columns_of(i);
        if from < self.offset {
            self.offset = from;
        } else if to > self.offset + width {
            self.offset = to.saturating_sub(width);
        }
    }

    /// A letter was typed: jump to the command it means. Letters that go on
    /// spelling the start of a name narrow to it (`c`, `o`, `m` is /compact).
    /// A letter that does not is a first letter again, and the same first
    /// letter again walks through the commands that start with it. When none
    /// starts with it, the nearest letter in the alphabet that one does
    /// stands in.
    pub fn jump(&mut self, width: usize, letter: char) {
        let letter = letter.to_ascii_lowercase();
        let longer = format!("/{}{letter}", self.typed);
        if let Some(i) = COMMANDS.iter().position(|c| c.name.starts_with(&longer)) {
            self.typed.push(letter);
            return self.go(width, i);
        }
        let initial = |c: &Cmd| c.name.as_bytes()[1];
        let Some(nearest) = COMMANDS.iter().map(initial).min_by_key(|b| (b.abs_diff(letter as u8), *b)) else { return };
        let starting: Vec<usize> = (0..COMMANDS.len()).filter(|i| initial(&COMMANDS[*i]) == nearest).collect();
        // From the one lit to the next that starts the same; from anywhere else, to the first.
        let at = self.sel.and_then(|sel| starting.iter().position(|i| *i == sel));
        let next = starting[at.map_or(0, |at| (at + 1) % starting.len())];
        self.typed = (nearest as char).to_string();
        self.go(width, next);
    }

    /// What shows in a bar `width` wide: pieces of text left to right, each
    /// with whether it is the lit command.
    pub fn pieces(&self, width: usize) -> Vec<(String, bool)> {
        let (lo, hi) = (self.offset, self.offset + width);
        let mut out = Vec::new();
        let mut from = 0;
        for (i, c) in COMMANDS.iter().enumerate() {
            let to = from + label_width(c);
            if to > lo && from < hi {
                let label = format!(" {} ", c.name);
                let cut = &label[lo.saturating_sub(from)..label.len() - to.saturating_sub(hi)];
                out.push((cut.to_string(), self.sel == Some(i)));
            }
            from = to;
        }
        out
    }

    /// The lit command, said in full for the line under the strip.
    pub fn about(&self) -> Option<String> {
        let c = &COMMANDS[self.sel?];
        Some(if c.args.is_empty() { format!("{} · {}", c.name, c.does) } else { format!("{} {} · {}", c.name, c.args, c.does) })
    }
}

/// What picking `c` puts in the input instead of running it: a command that
/// cannot run without being told something waits for it to be typed.
pub fn needs_typing(c: &Cmd) -> Option<String> {
    c.args.starts_with('<').then(|| format!("{} ", c.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(bar: &Bar, width: usize) -> String {
        bar.pieces(width).into_iter().map(|(text, _)| text).collect()
    }

    fn lit(bar: &Bar, width: usize) -> Vec<String> {
        bar.pieces(width).into_iter().filter(|(_, lit)| *lit).map(|(text, _)| text).collect()
    }

    #[test]
    fn a_slash_after_a_lone_slash_is_the_key_held() {
        assert!(held("/"));
        assert!(!held("") && !held("/g") && !held("a/") && !held("see /"), "the first slash, or one in a sentence, is typing");
    }

    #[test]
    fn the_pointer_lights_what_is_under_it_and_slides_a_long_strip() {
        let width = 60;
        assert!(strip_width() > width, "the test is of a strip that does not fit");
        let mut bar = Bar::open(width, None);
        assert_eq!((bar.sel, lit(&bar, width).len()), (None, 0), "nothing is lit until the pointer or a key says so");
        assert!(shown(&bar, width).starts_with(" /goal  /goals "));

        bar.point(width, 0);
        assert_eq!(lit(&bar, width), vec![" /goal "]);
        // At the right edge the strip has slid to its end, and the last command is under the pointer.
        bar.point(width, width - 1);
        assert_eq!(bar.sel, Some(COMMANDS.len() - 1));
        assert!(shown(&bar, width).ends_with(" /quit "));
        // A pointer beyond the bar counts as its edge.
        bar.point(width, 500);
        assert_eq!(bar.sel, Some(COMMANDS.len() - 1));
        // Every column shows exactly the bar's width, and one command is lit, wherever the pointer is.
        let mut before = None;
        for col in 0..width {
            bar.point(width, col);
            assert_eq!(shown(&bar, width).len(), width, "column {col}");
            // The lit command is the one the pointer is on, and the light only ever moves right.
            let mut at = 0;
            for (text, on) in bar.pieces(width) {
                if on {
                    assert!((at..at + text.len()).contains(&col), "column {col}");
                }
                at += text.len();
            }
            assert_eq!(lit(&bar, width).len(), 1, "column {col}");
            assert!(col == 0 || bar.sel >= before, "column {col}");
            before = bar.sel;
        }
        // Crossing left to right passes over every command.
        let mut seen = std::collections::BTreeSet::new();
        for col in 0..400 {
            bar.point(400, col);
            seen.insert(bar.sel.unwrap());
        }
        assert_eq!(seen.len(), COMMANDS.len());
    }

    #[test]
    fn a_strip_that_fits_does_not_slide() {
        let width = strip_width() + 20;
        let mut bar = Bar::open(width, Some(1));
        assert_eq!(bar.sel, Some(0));
        bar.point(width, width - 1);
        assert_eq!(bar.sel, Some(COMMANDS.len() - 1), "past the strip's end is its last command");
        assert_eq!(shown(&bar, width).len(), strip_width());
        bar.point(0, 3); // no room at all: nothing to do, and nothing to divide by
        bar.point(1, 0);
        assert_eq!(bar.sel, Some(0));
    }

    #[test]
    fn the_arrows_walk_the_commands_and_keep_the_lit_one_in_view() {
        let width = 40;
        let mut bar = Bar::open(width, None);
        bar.step(width, true);
        assert_eq!(bar.sel, Some(0));
        for _ in 0..COMMANDS.len() - 1 {
            bar.step(width, true);
            let whole = format!(" {} ", COMMANDS[bar.sel.unwrap()].name);
            assert_eq!(lit(&bar, width), vec![whole], "the lit command shows whole");
        }
        assert_eq!(bar.sel, Some(COMMANDS.len() - 1));
        bar.step(width, true);
        assert_eq!((bar.sel, lit(&bar, width)), (Some(0), vec![" /goal ".to_string()]), "round to the start");
        bar.step(width, false);
        assert_eq!(lit(&bar, width), vec![" /quit "], "and back round to the end");
        assert_eq!(Bar::open(width, None).about(), None);
        assert_eq!(bar.about().as_deref(), Some("/quit · leave; work continues"));
    }

    #[test]
    fn a_letter_jumps_to_the_commands_that_start_with_it() {
        let width = 40;
        let name = |bar: &Bar| COMMANDS[bar.sel.unwrap()].name;
        let mut bar = Bar::open(width, None);
        bar.jump(width, 'c');
        assert_eq!((name(&bar), lit(&bar, width)), ("/continue", vec![" /continue ".to_string()]), "the first of them, and in view");
        // The same letter again walks through them and comes back round.
        let mut walked = vec![name(&bar)];
        for _ in 0..5 {
            bar.jump(width, 'c');
            walked.push(name(&bar));
        }
        assert_eq!(walked, vec!["/continue", "/compact", "/cd", "/clear", "/cleargoal", "/config"]);
        bar.jump(width, 'c');
        assert_eq!(name(&bar), "/continue");
        // Letters that spell on narrow to a name.
        let mut bar = Bar::open(width, None);
        for (letter, lands) in [('c', "/continue"), ('o', "/continue"), ('m', "/compact")] {
            bar.jump(width, letter);
            assert_eq!(name(&bar), lands, "after {letter}");
        }
        // One that does not spell on is a first letter again.
        bar.jump(width, 't');
        assert_eq!(name(&bar), "/trace");
        bar.jump(width, 'K');
        assert_eq!(name(&bar), "/keys", "capitals count as their letter");
        // No command starts with e or x: the nearest letter that one does stands in.
        let mut bar = Bar::open(width, None);
        bar.jump(width, 'e');
        assert_eq!(name(&bar), "/daemonrestart", "d and f are as near: the earlier letter");
        bar.jump(width, 'x');
        assert_eq!(name(&bar), "/voice");
        // The mouse or an arrow starts the spelling afresh.
        let mut bar = Bar::open(width, None);
        bar.jump(width, 'c');
        bar.step(width, true);
        bar.jump(width, 'o');
        assert_ne!(name(&bar), "/continue", "o is no longer the second letter of anything");
        for c in COMMANDS {
            assert!(c.name.as_bytes()[1].is_ascii_lowercase(), "{} starts with a letter to jump to", c.name);
        }
    }

    #[test]
    fn a_command_that_must_be_told_something_waits_in_the_input() {
        let by = |name: &str| COMMANDS.iter().find(|c| c.name == name).unwrap();
        assert_eq!(needs_typing(by("/goal")).as_deref(), Some("/goal "));
        assert_eq!(needs_typing(by("/theme")), None, "what it takes is optional: it opens its list");
        assert_eq!(needs_typing(by("/trace")), None);
    }
}
