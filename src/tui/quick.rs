//! The quick bar: a strip of the slash commands that pops up above the input
//! when `/` is held down. The mouse runs left and right across it, the
//! command under the pointer lights up, a click runs it.

use std::time::{Duration, Instant};

use super::complete::{COMMANDS, Cmd};

/// Slashes closer together than this are a key held down and repeating, not
/// a key pressed again: keyboards repeat many times faster, fingers do not.
const REPEAT: Duration = Duration::from_millis(200);

/// Letters further apart than this no longer spell the same word.
const SPELLING: Duration = Duration::from_secs(1);

/// The slashes as they arrive, to tell `/` held down from `/` typed. No
/// terminal says when a key comes up, but every one repeats a key held down.
#[derive(Default)]
pub struct Slashes {
    last: Option<Instant>,
    /// The slash that just arrived came on the heels of another.
    rapid: bool,
    /// The bar closed with the key still down: what it goes on repeating is
    /// nobody's typing.
    draining: bool,
}

impl Slashes {
    /// A slash arrived. True when it is to be thrown away: the key is still
    /// down from a bar that has since closed.
    pub fn seen(&mut self, now: Instant) -> bool {
        self.rapid = self.last.is_some_and(|at| now.duration_since(at) < REPEAT);
        self.last = Some(now);
        self.draining &= self.rapid;
        self.draining
    }

    /// The bar closed. If the key is still repeating, the rest of its run is thrown away.
    pub fn closed(&mut self, now: Instant) {
        self.draining = self.last.is_some_and(|at| now.duration_since(at) < REPEAT);
    }

    /// Whether the slash that just arrived is the key held down: the third
    /// in a row at the start of the input, on the heels of the second. Two
    /// are left alone, so that a message can start with `//`.
    pub fn held(&self, input: &str) -> bool {
        self.rapid && input == "//"
    }
}

/// A command as it stands on the strip: its name with a space each side.
fn label(c: &Cmd) -> String {
    format!(" {} ", c.name)
}

/// How wide a command is on the strip.
fn label_width(c: &Cmd) -> usize {
    c.name.chars().count() + 2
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
    /// The letters typed to jump to a command, while they still spell the start of one,
    /// and when the last of them was typed.
    typed: String,
    typed_at: Option<Instant>,
}

impl Bar {
    /// The bar as it opens: nothing is lit until the mouse moves or a key says what. Where
    /// the mouse was left lying is not a choice.
    pub fn open() -> Bar {
        Bar { sel: None, offset: 0, typed: String::new(), typed_at: None }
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
        // With a column to spare each side, where the edge marks that the strip runs on.
        let (from, to) = columns_of(i);
        if from < self.offset + 1 {
            self.offset = from.saturating_sub(1);
        } else if to + 1 > self.offset + width {
            self.offset = (to + 1).saturating_sub(width).min(strip_width().saturating_sub(width));
        }
    }

    /// A letter was typed: jump to the command it means. Letters that go on
    /// spelling the start of a name narrow to it (`c`, `o`, `m` is /compact).
    /// A letter that does not, or one typed after a pause, is a first letter
    /// again, and the same first letter again walks through the commands that
    /// start with it. When none starts with it, the nearest letter in the
    /// alphabet that one does stands in. A digit counts only where it spells
    /// on (`k`, `8` is /k8snodes): false says it was not for the bar.
    pub fn jump(&mut self, width: usize, letter: char, now: Instant) -> bool {
        let letter = letter.to_ascii_lowercase();
        let spelling = !self.typed.is_empty() && self.typed_at.is_some_and(|at| now.duration_since(at) < SPELLING);
        let longer = format!("/{}{letter}", self.typed);
        if spelling && let Some(i) = COMMANDS.iter().position(|c| c.name.starts_with(&longer)) {
            self.typed.push(letter);
            self.typed_at = Some(now);
            self.go(width, i);
            return true;
        }
        if !letter.is_ascii_lowercase() {
            return false;
        }
        self.typed_at = Some(now);
        let initial = |c: &Cmd| c.name.as_bytes()[1];
        let Some(nearest) = COMMANDS.iter().map(initial).min_by_key(|b| (b.abs_diff(letter as u8), *b)) else { return false };
        let starting: Vec<usize> = (0..COMMANDS.len()).filter(|i| initial(&COMMANDS[*i]) == nearest).collect();
        // From the one lit to the next that starts the same; from anywhere else, to the first.
        let at = self.sel.and_then(|sel| starting.iter().position(|i| *i == sel));
        let next = starting[at.map_or(0, |at| (at + 1) % starting.len())];
        self.typed = (nearest as char).to_string();
        self.go(width, next);
        true
    }

    /// Whether there are commands out of sight to the left, and to the right,
    /// of a bar `width` wide.
    pub fn more(&self, width: usize) -> (bool, bool) {
        (self.offset > 0, self.offset + width < strip_width())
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
                // By characters, not bytes: a name need not be plain ASCII.
                let (skip, drop) = (lo.saturating_sub(from), to.saturating_sub(hi));
                let cut: String = label(c).chars().skip(skip).take(to - from - skip - drop).collect();
                out.push((cut, self.sel == Some(i)));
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
/// takes something, whether it must (`/goal`) or may (`/memory`), waits in
/// the input for it to be typed and for enter. One that takes nothing runs.
pub fn fills(c: &Cmd) -> Option<String> {
    (!c.args.is_empty()).then(|| format!("{} ", c.name))
}

/// The always-there mark on the input's frame that the bar slides out of:
/// what it says while the bar is away, and while it is up.
pub const TAB_IDLE: &str = " ◆ super · hold / ";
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

    fn shown(bar: &Bar, width: usize) -> String {
        bar.pieces(width).into_iter().map(|(text, _)| text).collect()
    }

    fn lit(bar: &Bar, width: usize) -> Vec<String> {
        bar.pieces(width).into_iter().filter(|(_, lit)| *lit).map(|(text, _)| text).collect()
    }

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_slash_held_down_is_told_from_slashes_typed() {
        let t0 = Instant::now();
        // Held: the first, the keyboard's wait, then the repeats close together.
        let mut s = Slashes::default();
        assert!(!s.seen(t0) && !s.held(""), "the first slash is typing");
        assert!(!s.seen(t0 + 500 * MS) && !s.held("/"), "so is the second: after the wait it could be a second press");
        assert!(!s.seen(t0 + 530 * MS) && s.held("//"), "the third, right behind it, is the key held down");
        // Typed: `//` to start a message, even quickly, and a third slash at a finger's pace.
        let mut s = Slashes::default();
        s.seen(t0);
        s.seen(t0 + 120 * MS);
        assert!(!s.held("/"));
        s.seen(t0 + 400 * MS);
        assert!(!s.held("//"));
        // Only at the start of the input.
        s.seen(t0 + 410 * MS);
        assert!(!s.held("a//") && !s.held("see //") && !s.held("/"));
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

    #[test]
    fn the_pointer_lights_what_is_under_it_and_slides_a_long_strip() {
        let width = 60;
        assert!(strip_width() > width, "the test is of a strip that does not fit");
        let mut bar = Bar::open();
        assert_eq!((bar.sel, lit(&bar, width).len()), (None, 0), "nothing is lit until the pointer or a key says so");
        assert!(shown(&bar, width).starts_with(" /goal  /goals "));
        assert_eq!(bar.more(width), (false, true), "there is more to the right, and it is said");
        assert_eq!(bar.more(strip_width()), (false, false));

        bar.point(width, 0);
        assert_eq!(lit(&bar, width), vec![" /goal "]);
        // At the right edge the strip has slid to its end, and the last command is under the pointer.
        bar.point(width, width - 1);
        assert_eq!(bar.sel, Some(COMMANDS.len() - 1));
        assert!(shown(&bar, width).ends_with(" /quit "));
        assert_eq!(bar.more(width), (true, false));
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
        let mut bar = Bar::open();
        bar.point(width, 1);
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
        let mut bar = Bar::open();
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
        assert_eq!(Bar::open().about(), None);
        assert_eq!(bar.about().as_deref(), Some("/quit · leave; work continues"));
    }

    #[test]
    fn a_letter_jumps_to_the_commands_that_start_with_it() {
        let width = 40;
        let name = |bar: &Bar| COMMANDS[bar.sel.unwrap()].name;
        let now = Instant::now();
        let mut bar = Bar::open();
        bar.jump(width, 'c', now);
        assert_eq!((name(&bar), lit(&bar, width)), ("/continue", vec![" /continue ".to_string()]), "the first of them, and in view");
        // The same letter again walks through them and comes back round.
        let mut walked = vec![name(&bar)];
        for _ in 0..5 {
            bar.jump(width, 'c', now);
            walked.push(name(&bar));
        }
        assert_eq!(walked, vec!["/continue", "/compact", "/cd", "/clear", "/cleargoal", "/config"]);
        bar.jump(width, 'c', now);
        assert_eq!(name(&bar), "/continue");
        // Letters that spell on narrow to a name.
        let mut bar = Bar::open();
        for (letter, lands) in [('c', "/continue"), ('o', "/continue"), ('m', "/compact")] {
            bar.jump(width, letter, now);
            assert_eq!(name(&bar), lands, "after {letter}");
        }
        // One that does not spell on is a first letter again.
        bar.jump(width, 't', now);
        assert_eq!(name(&bar), "/trace");
        bar.jump(width, 'K', now);
        assert_eq!(name(&bar), "/keys", "capitals count as their letter");
        // No command starts with e or x: the nearest letter that one does stands in.
        let mut bar = Bar::open();
        bar.jump(width, 'e', now);
        assert_eq!(name(&bar), "/daemonrestart", "d and f are as near: the earlier letter");
        bar.jump(width, 'x', now);
        assert_eq!(name(&bar), "/voice");
        // The mouse or an arrow starts the spelling afresh.
        let mut bar = Bar::open();
        bar.jump(width, 'c', now);
        bar.step(width, true);
        bar.jump(width, 'o', now);
        assert_ne!(name(&bar), "/continue", "o is no longer the second letter of anything");
        // A digit spells on where a name has one, and is otherwise not for the bar.
        let mut bar = Bar::open();
        assert!(bar.jump(width, 'k', now) && bar.jump(width, '8', now));
        assert_eq!((name(&bar), lit(&bar, width)), ("/k8snodes", vec![" /k8snodes ".to_string()]));
        assert!(!bar.jump(width, '9', now) && !Bar::open().jump(width, '8', now));
        assert!(!bar.jump(width, '-', now));
        // After a pause the spelling starts afresh: t, then h, is /help and not /theme.
        let mut bar = Bar::open();
        bar.jump(width, 't', now);
        bar.jump(width, 'h', now + SPELLING / 2);
        assert_eq!(name(&bar), "/theme", "typed together they spell on");
        let mut bar = Bar::open();
        bar.jump(width, 't', now);
        bar.jump(width, 'h', now + SPELLING * 2);
        assert_eq!(name(&bar), "/help");
        // And the same letter after a pause still walks on instead of going back to the first.
        let mut bar = Bar::open();
        bar.jump(width, 'c', now);
        bar.jump(width, 'c', now + SPELLING * 2);
        assert_eq!(name(&bar), "/compact");
        for c in COMMANDS {
            assert!(c.name.as_bytes()[1].is_ascii_lowercase(), "{} starts with a letter to jump to", c.name);
        }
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
