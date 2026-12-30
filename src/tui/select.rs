//! A stretch of the conversation picked out with the mouse: press, drag, let go, and it
//! is on the clipboard. The selection lives on the lines as they were laid out, and is
//! copied as the text was written: a line the window wrapped comes back as one line,
//! and the marks and indents the window put in front of it are left behind.

use ratatui::text::Line;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::render::Mark;

/// A place in the laid-out conversation: a line, and a column on it.
pub type Spot = (usize, u16);

#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    /// Where the button went down, and where the pointer has got to. Both cells are
    /// part of the selection, whichever comes first.
    pub anchor: Spot,
    pub head: Spot,
    /// The button is still down.
    pub held: bool,
    /// It has taken something in: a press that never moved selects nothing.
    pub shown: bool,
}

impl Selection {
    /// The two ends in reading order.
    pub fn span(&self) -> (Spot, Spot) {
        if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }
}

/// A line's text, without its colours.
pub fn plain(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// The part of `text` that starts in the columns `from..to`.
fn columns(text: &str, from: u16, to: u16) -> &str {
    let (mut col, mut start, mut end) = (0usize, None, text.len());
    for (at, c) in text.char_indices() {
        if col >= to as usize {
            end = at;
            break;
        }
        if col >= from as usize && start.is_none() {
            start = Some(at);
        }
        col += c.width().unwrap_or(0);
    }
    start.map(|s| &text[s..end]).unwrap_or("")
}

/// The columns of laid line `at` that a selection takes in, or `None` when it takes none:
/// never the line's lead, and never past the end of its text.
pub fn reach(text: &str, mark: &Mark, (from, to): (Spot, Spot), at: usize) -> Option<(u16, u16)> {
    if at < from.0 || at > to.0 {
        return None;
    }
    let first = if at == from.0 { from.1 } else { 0 }.max(mark.lead);
    let width = text.trim_end().width().min(u16::MAX as usize) as u16;
    let end = if at == to.0 { to.1.saturating_add(1) } else { u16::MAX }.min(width);
    (first < end).then_some((first, end))
}

/// What a selection copies: the text between its two ends, each wrapped line put back
/// together with what the wrap took out of it.
pub fn text(lines: &[Line], marks: &[Mark], span: (Spot, Spot)) -> String {
    let mut out = String::new();
    let last = span.1.0.min(lines.len().saturating_sub(1));
    for at in span.0.0..=last {
        let Some(line) = lines.get(at) else { break };
        let whole = plain(line);
        let mark = marks.get(at).cloned().unwrap_or_default();
        let piece = reach(&whole, &mark, span, at).map(|(from, to)| columns(&whole, from, to)).unwrap_or("");
        if at > span.0.0 {
            match &mark.cont {
                Some(gap) => out.push_str(gap),
                None => out.push('\n'),
            }
        }
        out.push_str(piece.trim_end());
    }
    out.trim_matches('\n').to_string()
}

/// The laid lines that are one line of the text: the one at `at` with those it carries
/// on from and those that carry on from it.
fn whole_line(marks: &[Mark], at: usize) -> (usize, usize) {
    let carries = |i: usize| marks.get(i).is_some_and(|m| m.cont.is_some());
    let mut first = at;
    while first > 0 && carries(first) {
        first -= 1;
    }
    let mut last = at;
    while carries(last + 1) {
        last += 1;
    }
    (first, last)
}

/// Each character of the text line that laid line `at` is part of, with where it sits on
/// screen. What a wrap took out is there too, with nowhere to sit.
fn spelled(lines: &[Line], marks: &[Mark], at: usize) -> Vec<(char, Option<Spot>)> {
    let (first, last) = whole_line(marks, at);
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate().take(last + 1).skip(first) {
        let mark = marks.get(i).cloned().unwrap_or_default();
        if i > first {
            out.extend(mark.cont.iter().flat_map(|gap| gap.chars()).map(|c| (c, None)));
        }
        let mut col = 0usize;
        let whole = plain(line);
        for c in whole.trim_end().chars() {
            if col >= mark.lead as usize {
                out.push((c, Some((i, col as u16))));
            }
            col += c.width().unwrap_or(0);
        }
    }
    out
}

/// What a double click takes: the word under the pointer, across a wrap if it was broken
/// by one. A word is what stands between spaces, less the brackets, quotes and full stops
/// around it, so a path or an address in a sentence comes away clean.
pub fn word_at(lines: &[Line], marks: &[Mark], at: Spot) -> Option<(Spot, Spot)> {
    if at.0 >= lines.len() {
        return None;
    }
    let chars = spelled(lines, marks, at.0);
    let hit = chars.iter().position(|(c, spot)| {
        spot.is_some_and(|(line, col)| line == at.0 && (col..col + c.width().unwrap_or(1).max(1) as u16).contains(&at.1))
    })?;
    if chars[hit].0.is_whitespace() {
        return None;
    }
    let (mut from, mut to) = (hit, hit);
    while from > 0 && !chars[from - 1].0.is_whitespace() {
        from -= 1;
    }
    while to + 1 < chars.len() && !chars[to + 1].0.is_whitespace() {
        to += 1;
    }
    while from < to && matches!(chars[from].0, '(' | '[' | '{' | '<' | '"' | '\'' | '`') {
        from += 1;
    }
    while to > from && matches!(chars[to].0, ')' | ']' | '}' | '>' | '"' | '\'' | '`' | '.' | ',' | ';' | ':' | '!' | '?') {
        to -= 1;
    }
    Some((chars[from].1?, chars[to].1?))
}

/// What a triple click takes: the whole line of text under the pointer, however many
/// lines of the window it was wrapped over.
pub fn line_at(lines: &[Line], marks: &[Mark], at: Spot) -> Option<(Spot, Spot)> {
    if at.0 >= lines.len() {
        return None;
    }
    let chars = spelled(lines, marks, at.0);
    let mut seen = chars.iter().filter(|(c, _)| !c.is_whitespace()).filter_map(|(_, spot)| *spot);
    let from = seen.next()?;
    Some((from, seen.next_back().unwrap_or(from)))
}

#[cfg(test)]
mod tests {
    use super::super::render::{Entry, Item};
    use super::*;

    fn laid(item: Item, width: usize) -> (Vec<Line<'static>>, Vec<Mark>) {
        let mut entry = Entry::new(item);
        let (lines, _, marks) = entry.laid(width, true, 0, "");
        (lines.to_vec(), marks.to_vec())
    }

    #[test]
    fn a_wrapped_reply_copies_as_it_was_written() {
        let said = "The quick brown fox jumps over the lazy dog and then keeps on going for a while.";
        let (lines, marks) = laid(Item::Assistant { text: said.into() }, 30);
        assert!(lines.len() > 2, "it wrapped: {lines:?}");
        // Everything, from the first cell to far past the last.
        assert_eq!(text(&lines, &marks, ((0, 0), (lines.len(), 500))), said);
        // From the middle of the first line to the middle of the second: one line, one space.
        let first = plain(&lines[0]);
        let picked = text(&lines, &marks, ((0, 4), (1, 4)));
        assert_eq!(picked, format!("{} {}", &first[4..], &plain(&lines[1])[..5]));
        assert!(!picked.contains('\n'));
    }

    #[test]
    fn a_long_word_broken_by_the_window_copies_whole() {
        let path = "/home/someone/projects/a-very-long-directory-name/and/another/one/file.rs";
        let (lines, marks) = laid(Item::Assistant { text: format!("See {path} for it.") }, 24);
        let all = text(&lines, &marks, ((0, 0), (lines.len(), 500)));
        assert_eq!(all, format!("See {path} for it."), "no space where the word was cut");
        // A double click anywhere on it takes the path, and not the full stop after "it".
        let hit = lines.iter().position(|l| plain(l).contains("very")).expect("drawn");
        let span = word_at(&lines, &marks, (hit, 2)).expect("a word");
        assert_eq!(text(&lines, &marks, span), path);
    }

    #[test]
    fn code_copies_without_the_indent_the_window_gave_it() {
        let said = "Run:\n```sh\nif true; then\n    echo hi\nfi\n```";
        let (lines, marks) = laid(Item::Assistant { text: said.into() }, 60);
        // Rows: "Run:", "  sh [Copy]", "  if true; then", "      echo hi", "  fi".
        assert_eq!(text(&lines, &marks, ((2, 0), (4, 500))), "if true; then\n    echo hi\nfi");
        assert_eq!(reach(&plain(&lines[2]), &marks[2], ((2, 0), (4, 500)), 2), Some((2, 15)), "the indent is not lit");
    }

    #[test]
    fn an_entrys_mark_and_hanging_indent_stay_behind() {
        let (lines, marks) = laid(Item::User { text: "what is the status of nscale serverless prod today".into() }, 30);
        assert!(plain(&lines[0]).starts_with("› ") && plain(&lines[1]).starts_with("  "));
        assert_eq!(text(&lines, &marks, ((0, 0), (lines.len(), 500))), "what is the status of nscale serverless prod today");
        // A list item keeps its marker, and what wraps under it joins on.
        let (lines, marks) = laid(Item::Assistant { text: "- one two three four five six seven eight nine ten".into() }, 24);
        assert_eq!(text(&lines, &marks, ((0, 0), (lines.len(), 500))), "- one two three four five six seven eight nine ten");
    }

    #[test]
    fn lines_the_text_broke_itself_stay_apart() {
        let (lines, marks) = laid(Item::Assistant { text: "one\ntwo\n\nthree".into() }, 40);
        assert_eq!(text(&lines, &marks, ((0, 0), (lines.len(), 500))), "one\ntwo\n\nthree");
        assert_eq!(text(&lines, &marks, ((0, 1), (1, 1))), "ne\ntw");
        // Ends given backwards are the same selection.
        let back = Selection { anchor: (1, 1), head: (0, 1), held: false, shown: true };
        assert_eq!(back.span(), ((0, 1), (1, 1)));
    }

    #[test]
    fn a_double_click_takes_a_word_and_a_triple_click_the_line() {
        let (lines, marks) = laid(Item::Assistant { text: "Open (`src/main.rs`), then run it twice over to be sure of it.".into() }, 30);
        let span = word_at(&lines, &marks, (0, 8)).expect("a word");
        assert_eq!(text(&lines, &marks, span), "src/main.rs", "brackets and the comma are not the word");
        assert_eq!(word_at(&lines, &marks, (0, 4)), None, "a space is no word");
        let span = line_at(&lines, &marks, (1, 3)).expect("a line");
        assert_eq!(text(&lines, &marks, span), "Open (src/main.rs), then run it twice over to be sure of it.");
        assert_eq!(word_at(&lines, &marks, (9, 0)), None, "past the end");
    }

    #[test]
    fn wide_characters_are_counted_by_the_cells_they_fill() {
        assert_eq!(columns("日本語 text", 2, 6), "本語");
        assert_eq!(columns("abc", 1, 2), "b");
        assert_eq!(columns("abc", 5, 9), "");
    }
}
