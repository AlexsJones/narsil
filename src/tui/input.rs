//! The message input: a small multi-line editor with history.

use unicode_width::UnicodeWidthChar;

/// A multi-line paste, or a copied image, held beside the text and shown as one chip.
struct HeldPaste {
    /// A private-use character standing in for the paste inside `text`.
    marker: char,
    /// The paste itself, or for an image the mark that sends it.
    text: String,
    /// A copied image: drawn `[image]`, and `text` is `[image: path]`.
    image: bool,
}

/// A chip as drawn: visual row, column, width, and the marker it stands for.
type ChipHit = (usize, usize, usize, char);

pub struct InputBox {
    pub text: String,
    /// Byte offset of the cursor in `text`.
    pub cursor: usize,
    history: Vec<String>,
    hist_pos: Option<usize>,
    draft: String,
    /// Multi-line pastes, in the order they were made. A paste whose marker is
    /// no longer in `text` or `draft` is dropped.
    pastes: Vec<HeldPaste>,
}

impl InputBox {
    pub fn new(history: Vec<String>) -> Self {
        InputBox { text: String::new(), cursor: 0, history, hist_pos: None, draft: String::new(), pastes: Vec::new() }
    }

    /// Put a paste in at the cursor. One line stays as text. More than one line
    /// becomes a single chip, `[pasted N lines]`, so the input does not fill
    /// with it. The whole paste is what `take` hands back.
    pub fn insert_paste(&mut self, raw: &str) {
        let s = raw.replace("\r\n", "\n").replace('\r', "\n");
        if s.lines().count() >= 2
            && let Some(marker) = self.fresh_marker()
        {
            self.pastes.push(HeldPaste { marker, text: s, image: false });
            let mut buf = [0u8; 4];
            self.insert(marker.encode_utf8(&mut buf));
            return;
        }
        self.insert(&s);
    }

    /// Put a copied image in at the cursor as one chip, `[image]`. What `take`
    /// hands back is the mark that sends it, the same one a dropped file uses.
    /// With no marker left, that mark goes in as text.
    pub fn insert_image(&mut self, path: &std::path::Path) {
        let mark = crate::attach::mark(path);
        if let Some(marker) = self.fresh_marker() {
            self.pastes.push(HeldPaste { marker, text: mark, image: true });
            let mut buf = [0u8; 4];
            self.insert(marker.encode_utf8(&mut buf));
            return;
        }
        self.insert(&mark);
    }

    fn fresh_marker(&self) -> Option<char> {
        (0..32).find_map(|i| {
            let c = char::from_u32(0xE000 + i)?;
            (!self.text.contains(c) && !self.draft.contains(c) && self.pastes.iter().all(|p| p.marker != c)).then_some(c)
        })
    }

    /// Drop pastes whose chip is gone from the text and from the history draft.
    pub fn prune(&mut self) {
        self.pastes.retain(|p| self.text.contains(p.marker) || self.draft.contains(p.marker));
    }

    pub fn has_paste(&self) -> bool {
        self.pastes.iter().any(|p| self.text.contains(p.marker))
    }

    /// The paste a chip stands for, when that chip is still in the text.
    pub fn paste_body(&self, marker: char) -> Option<&str> {
        self.pastes.iter().find(|p| p.marker == marker && self.text.contains(marker)).map(|p| p.text.as_str())
    }

    /// Whether that chip is a copied image rather than a multi-line paste.
    pub fn paste_is_image(&self, marker: char) -> bool {
        self.pastes.iter().any(|p| p.marker == marker && p.image && self.text.contains(marker))
    }

    /// The latest paste still shown, for a hover that is not on a particular chip.
    pub fn last_marker(&self) -> Option<char> {
        self.pastes.iter().rev().find(|p| self.text.contains(p.marker)).map(|p| p.marker)
    }

    /// The chip drawn at this visual cell, if the pointer is on one.
    pub fn chip_at(&self, width: usize, row: usize, col: usize) -> Option<char> {
        self.walk(width).2.into_iter().find(|c| c.0 == row && (c.1..c.1 + c.2).contains(&col)).map(|c| c.3)
    }

    fn expand(&self, text: &str) -> String {
        let mut out = String::new();
        for c in text.chars() {
            match self.pastes.iter().find(|p| p.marker == c) {
                Some(p) => out.push_str(&p.text),
                None => out.push(c),
            }
        }
        out
    }

    fn label(n: usize) -> String {
        if n == 1 { "[pasted 1 line]".to_string() } else { format!("[pasted {n} lines]") }
    }

    fn shown(p: &HeldPaste) -> String {
        if p.image { "[image]".to_string() } else { Self::label(p.text.lines().count()) }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn insert(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    fn prev_boundary(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    }

    fn next_boundary(&self) -> usize {
        self.text[self.cursor..].chars().next().map(|c| self.cursor + c.len_utf8()).unwrap_or(self.text.len())
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            let p = self.prev_boundary();
            self.text.replace_range(p..self.cursor, "");
            self.cursor = p;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            let n = self.next_boundary();
            self.text.replace_range(self.cursor..n, "");
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.prev_boundary();
    }

    pub fn right(&mut self) {
        self.cursor = self.next_boundary();
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map(|i| i + 1).unwrap_or(0)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map(|i| self.cursor + i).unwrap_or(self.text.len())
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    pub fn word_left(&mut self) {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end_matches(|c: char| !c.is_alphanumeric());
        self.cursor = trimmed.rfind(|c: char| !c.is_alphanumeric()).map(|i| i + trimmed[i..].chars().next().map_or(1, char::len_utf8)).unwrap_or(0);
    }

    pub fn word_right(&mut self) {
        let after = &self.text[self.cursor..];
        let skipped = after.len() - after.trim_start_matches(|c: char| !c.is_alphanumeric()).len();
        let rest = &after[skipped..];
        let word = rest.find(|c: char| !c.is_alphanumeric()).unwrap_or(rest.len());
        self.cursor += skipped + word;
    }

    pub fn delete_word(&mut self) {
        let end = self.cursor;
        self.word_left();
        self.text.replace_range(self.cursor..end, "");
    }

    pub fn kill_to_end(&mut self) {
        let e = self.line_end();
        self.text.replace_range(self.cursor..e, "");
    }

    pub fn kill_to_start(&mut self) {
        let s = self.line_start();
        self.text.replace_range(s..self.cursor, "");
        self.cursor = s;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.hist_pos = None;
        self.draft.clear();
        self.pastes.clear();
    }

    pub fn set(&mut self, text: String) {
        self.cursor = text.len();
        self.text = text;
        self.prune();
    }

    /// Take the text for sending and remember it in history.
    pub fn take(&mut self) -> String {
        let raw = std::mem::take(&mut self.text);
        let text = self.expand(&raw);
        self.pastes.clear();
        self.cursor = 0;
        self.hist_pos = None;
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        text
    }

    fn on_first_line(&self) -> bool {
        !self.text[..self.cursor].contains('\n')
    }

    fn on_last_line(&self) -> bool {
        !self.text[self.cursor..].contains('\n')
    }

    /// Up: previous line of a multi-line draft, otherwise older history.
    pub fn up(&mut self) {
        if !self.on_first_line() {
            let col = self.text[self.line_start()..self.cursor].chars().count();
            let prev_end = self.line_start() - 1;
            let prev_start = self.text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let line = &self.text[prev_start..prev_end];
            self.cursor = prev_start + line.char_indices().nth(col).map(|(i, _)| i).unwrap_or(line.len());
            return;
        }
        if self.history.is_empty() {
            return;
        }
        let pos = match self.hist_pos {
            None => {
                self.draft = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(p) => p - 1,
        };
        self.hist_pos = Some(pos);
        self.set(self.history[pos].clone());
    }

    /// Down: next line of a multi-line draft, otherwise newer history.
    pub fn down(&mut self) {
        if !self.on_last_line() {
            let col = self.text[self.line_start()..self.cursor].chars().count();
            let next_start = self.line_end() + 1;
            let next_end = self.text[next_start..].find('\n').map(|i| next_start + i).unwrap_or(self.text.len());
            let line = &self.text[next_start..next_end];
            self.cursor = next_start + line.char_indices().nth(col).map(|(i, _)| i).unwrap_or(line.len());
            return;
        }
        match self.hist_pos {
            None => {}
            Some(p) if p + 1 < self.history.len() => {
                self.hist_pos = Some(p + 1);
                self.set(self.history[p + 1].clone());
            }
            Some(_) => {
                self.hist_pos = None;
                let draft = std::mem::take(&mut self.draft);
                self.set(draft);
            }
        }
    }

    /// Wrap for display. Returns the visual lines and the cursor's (row, column).
    /// A paste chip is one unit: `[pasted N lines]`, not the pasted text.
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let (lines, cursor, _) = self.walk(width);
        (lines, cursor)
    }

    /// Visual lines, the cursor, and each chip as (row, column, width, marker).
    fn walk(&self, width: usize) -> (Vec<String>, (usize, usize), Vec<ChipHit>) {
        let width = width.max(4);
        let mut lines = vec![String::new()];
        let mut col = 0usize;
        let mut cursor = (0usize, 0usize);
        let mut chips = Vec::new();
        for (i, c) in self.text.char_indices() {
            if i == self.cursor {
                cursor = (lines.len() - 1, col);
            }
            if c == '\n' {
                lines.push(String::new());
                col = 0;
                continue;
            }
            let chip = self.pastes.iter().find(|p| p.marker == c).map(Self::shown);
            let shown = chip.clone().unwrap_or_else(|| c.to_string());
            let w = chip.as_ref().map(|s| s.chars().count()).unwrap_or_else(|| c.width().unwrap_or(0));
            if col + w > width && col > 0 {
                lines.push(String::new());
                col = 0;
                if i == self.cursor {
                    cursor = (lines.len() - 1, 0);
                }
            }
            if chip.is_some() {
                chips.push((lines.len() - 1, col, w, c));
            }
            lines.last_mut().expect("at least one line").push_str(&shown);
            col += w;
        }
        if self.cursor >= self.text.len() {
            cursor = (lines.len() - 1, col);
        }
        (lines, cursor, chips)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_respects_multibyte_characters() {
        let mut b = InputBox::new(vec![]);
        b.insert("héllo wörld");
        b.left();
        b.left();
        b.backspace();
        assert_eq!(b.text, "héllo wöld");
        b.word_left();
        b.insert("big ");
        assert_eq!(b.text, "héllo big wöld");
        b.end();
        b.delete_word();
        assert_eq!(b.text, "héllo big ");
        b.home();
        b.delete();
        assert_eq!(b.text, "éllo big ");
    }

    #[test]
    fn history_walks_back_and_restores_the_draft() {
        let mut b = InputBox::new(vec!["first".into(), "second".into()]);
        b.insert("draft");
        b.up();
        assert_eq!(b.text, "second");
        b.up();
        assert_eq!(b.text, "first");
        b.up();
        assert_eq!(b.text, "first");
        b.down();
        b.down();
        assert_eq!(b.text, "draft");
        assert_eq!(b.take(), "draft");
        b.up();
        assert_eq!(b.text, "draft", "sent text joins the history");
    }

    #[test]
    fn layout_wraps_and_tracks_the_cursor() {
        let mut b = InputBox::new(vec![]);
        b.insert("abcdefgh\nxy");
        let (lines, cursor) = b.layout(5);
        assert_eq!(lines, vec!["abcde", "fgh", "xy"]);
        assert_eq!(cursor, (2, 2));
        b.up();
        let (_, cursor) = b.layout(5);
        assert_eq!(cursor, (0, 2), "up moves to the same column of the previous logical line");
    }

    #[test]
    fn a_multiline_paste_is_a_chip_until_it_is_sent() {
        let mut b = InputBox::new(vec![]);
        let body = "alpha\nbeta is the secret line\ngamma";
        b.insert_paste(body);
        assert!(!b.text.contains("secret"), "the body stays out of the editor: {}", b.text);
        assert!(b.has_paste());
        let (lines, cursor) = b.layout(40);
        assert_eq!(lines, vec!["[pasted 3 lines]"]);
        assert_eq!(cursor, (0, "[pasted 3 lines]".chars().count()));
        // One line, or a line with a trailing newline, stays text.
        let mut one = InputBox::new(vec![]);
        one.insert_paste("just one line");
        assert_eq!(one.text, "just one line");
        one.insert_paste("also one\n");
        assert!(one.text.contains("also one") && !one.has_paste());
        // Sending hands the whole paste back, and remembers that, not the chip.
        assert_eq!(b.take(), body);
        assert!(!b.has_paste());
        b.up();
        assert_eq!(b.text, body);
    }

    #[test]
    fn backspace_removes_a_paste_chip_as_one_character() {
        let mut b = InputBox::new(vec![]);
        b.insert("hi ");
        b.insert_paste("a\nb\nc");
        b.backspace();
        assert_eq!(b.text, "hi ");
        assert!(!b.has_paste());
    }

    #[test]
    fn a_copied_image_is_a_chip_until_it_is_sent() {
        let mut b = InputBox::new(vec![]);
        let path = std::path::Path::new("/tmp/clipboard-shot.png");
        b.insert("see ");
        b.insert_image(path);
        assert!(!b.text.contains("clipboard-shot"), "the path stays out of the editor: {}", b.text);
        assert!(b.has_paste());
        let (lines, cursor) = b.layout(40);
        assert_eq!(lines, vec!["see [image]"]);
        assert_eq!(cursor, (0, "see [image]".chars().count()));
        b.backspace();
        assert_eq!(b.text, "see ");
        assert!(!b.has_paste(), "backspace removes the chip as one character");
        b.insert_image(path);
        let sent = b.take();
        assert_eq!(sent, format!("see {}", crate::attach::mark(path)));
        assert_eq!(crate::attach::marked(&sent), vec!["/tmp/clipboard-shot.png".to_string()]);
        assert!(!b.has_paste());
    }

    #[test]
    fn history_walk_keeps_the_image_behind_the_chip() {
        let mut b = InputBox::new(vec!["old".into()]);
        let path = std::path::Path::new("/tmp/clipboard-shot.png");
        b.insert_image(path);
        b.up();
        assert_eq!(b.text, "old");
        b.down();
        let (lines, _) = b.layout(40);
        assert_eq!(lines, vec!["[image]"]);
        assert_eq!(b.take(), crate::attach::mark(path));
    }

    #[test]
    fn a_typed_image_mark_is_not_a_chip() {
        let mut b = InputBox::new(vec![]);
        b.insert("[image: /tmp/shot.png]");
        let (lines, _) = b.layout(80);
        assert_eq!(lines, vec!["[image: /tmp/shot.png]"]);
        assert!(!b.has_paste());
    }

    #[test]
    fn an_image_with_no_marker_left_is_the_mark_as_text() {
        let mut b = InputBox::new(vec![]);
        let path = std::path::Path::new("/tmp/shot.png");
        for _ in 0..32 {
            b.insert_image(path);
        }
        let before = b.text.clone();
        b.insert_image(path);
        assert!(b.text.contains("[image: /tmp/shot.png]"), "the mark goes in as text: {}", b.text);
        assert!(b.text.starts_with(&before));
    }

    #[test]
    fn history_walk_keeps_the_paste_behind_the_chip() {
        let mut b = InputBox::new(vec!["old".into()]);
        b.insert_paste("one\ntwo");
        b.up();
        assert_eq!(b.text, "old");
        b.down();
        let (lines, _) = b.layout(40);
        assert_eq!(lines, vec!["[pasted 2 lines]"]);
        assert_eq!(b.take(), "one\ntwo");
    }
}
