//! The /vault window: how the Obsidian vault is reached, a way to look again, and its settings.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::ObsidianConfig;
use crate::obsidian::Link;

/// The rows of the window, in the order they are shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Row {
    Connection,
    Vault,
    Folder,
    Wait,
    Memory,
    GoalNotes,
    Lookup,
    Closed,
}

const ROWS: [Row; 8] = [Row::Connection, Row::Vault, Row::Folder, Row::Wait, Row::Memory, Row::GoalNotes, Row::Lookup, Row::Closed];

/// What a key asks of the window's owner.
#[derive(Debug, PartialEq)]
pub enum Act {
    Nothing,
    Close,
    /// Look at the vault's drive and its server again.
    Look,
    /// Keep these settings: write them to config.toml and have the daemon read them.
    Keep(ObsidianConfig),
}

pub struct VaultView {
    pub sel: usize,
    /// The settings as they stand.
    pub cfg: ObsidianConfig,
    /// How the vault is reached, once that has been looked at. None: being looked at now.
    pub link: Option<Link>,
    /// The text being typed for the row under the cursor.
    pub typing: Option<String>,
    /// Why what was typed was not kept.
    pub said: String,
    /// Vaults the Obsidian app knows, offered with tab while the vault's path is typed.
    known: Vec<PathBuf>,
    offered: usize,
}

impl VaultView {
    pub fn new(cfg: ObsidianConfig, known: Vec<PathBuf>) -> VaultView {
        VaultView { sel: 0, cfg, link: None, typing: None, said: String::new(), known, offered: 0 }
    }

    fn row(&self) -> Row {
        ROWS[self.sel.min(ROWS.len() - 1)]
    }

    pub fn title(&self) -> String {
        "obsidian vault".to_string()
    }

    pub fn hint(&self) -> &'static str {
        match (&self.typing, self.row()) {
            (Some(_), Row::Vault) if !self.known.is_empty() => "enter keep · tab a vault Obsidian knows · esc leave it as it was",
            (Some(_), _) => "enter keep · esc leave it as it was",
            (None, Row::Connection) => "↑↓ · enter look again · esc close",
            (None, Row::Memory | Row::GoalNotes | Row::Lookup) => "↑↓ · enter switch · r look again · esc close",
            (None, _) => "↑↓ · enter change · r look again · esc close",
        }
    }

    /// What a row holds, as it is shown and as it is typed.
    fn value(&self, row: Row) -> String {
        match row {
            Row::Connection => String::new(),
            Row::Vault => self.cfg.vault.clone(),
            Row::Folder => self.cfg.folder.clone(),
            Row::Wait => self.cfg.timeout_secs.to_string(),
            Row::Memory => (if self.cfg.memory_in_vault { "in the vault" } else { "on this machine" }).to_string(),
            Row::GoalNotes => yes(self.cfg.goal_notes),
            Row::Lookup => yes(self.cfg.lookup),
            Row::Closed => self.cfg.exclude.join(", "),
        }
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = ROWS
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let name = match row {
                    Row::Connection => "connection",
                    Row::Vault => "vault",
                    Row::Folder => "narsil's folder",
                    Row::Wait => "wait",
                    Row::Memory => "memory notes",
                    Row::GoalNotes => "a note per goal",
                    Row::Lookup => "look up notes",
                    Row::Closed => "closed parts",
                };
                let shown = match (&self.typing, row) {
                    (Some(text), _) if i == self.sel => format!("{text}▏"),
                    (_, Row::Connection) if self.cfg.vault.trim().is_empty() => "no vault is set: enter a path under vault to turn the integration on".to_string(),
                    (_, Row::Connection) => self.link.as_ref().map(Link::describe).unwrap_or_else(|| "looking…".to_string()),
                    (_, Row::Vault) if self.cfg.vault.trim().is_empty() => "(none)".to_string(),
                    (_, Row::Wait) => format!("{} s for the drive to answer before the vault is away", self.cfg.timeout_secs),
                    (_, Row::Closed) if self.cfg.exclude.is_empty() => "(none)".to_string(),
                    _ => self.value(*row),
                };
                format!("{name:<16} {shown}")
            })
            .collect();
        let drive = self.link.as_ref().map(Link::drive_line).unwrap_or_default();
        for more in [drive, self.said.clone()].into_iter().filter(|line| !line.is_empty()) {
            lines.push(String::new());
            lines.push(more);
        }
        lines
    }

    pub fn key(&mut self, key: KeyEvent) -> Act {
        let held = key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Act::Close;
        }
        let row = self.row();
        if let Some(text) = &mut self.typing {
            match key.code {
                KeyCode::Esc => {
                    self.typing = None;
                    self.said.clear();
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Tab if row == Row::Vault && !self.known.is_empty() => {
                    *text = self.known[self.offered % self.known.len()].to_string_lossy().into_owned();
                    self.offered += 1;
                }
                KeyCode::Char(c) if !held => text.push(c),
                KeyCode::Enter => return self.keep(row),
                _ => {}
            }
            return Act::Nothing;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1).min(ROWS.len() - 1),
            KeyCode::Home => self.sel = 0,
            KeyCode::End => self.sel = ROWS.len() - 1,
            KeyCode::Char('r') => return self.look(),
            KeyCode::Enter | KeyCode::Char(' ') => match row {
                Row::Connection => return self.look(),
                Row::Memory | Row::GoalNotes | Row::Lookup => {
                    let mut cfg = self.cfg.clone();
                    match row {
                        Row::Memory => cfg.memory_in_vault = !cfg.memory_in_vault,
                        Row::GoalNotes => cfg.goal_notes = !cfg.goal_notes,
                        _ => cfg.lookup = !cfg.lookup,
                    }
                    self.cfg = cfg.clone();
                    return Act::Keep(cfg);
                }
                _ => {
                    self.said.clear();
                    self.typing = Some(self.value(row));
                }
            },
            _ => {}
        }
        Act::Nothing
    }

    fn look(&mut self) -> Act {
        self.link = None;
        self.said.clear();
        Act::Look
    }

    /// Take what was typed for `row`, if it can be what that row holds.
    fn keep(&mut self, row: Row) -> Act {
        let text = self.typing.clone().unwrap_or_default();
        let text = text.trim();
        let mut cfg = self.cfg.clone();
        match row {
            Row::Vault => cfg.vault = text.to_string(),
            Row::Folder if text.is_empty() || text.starts_with('/') || text.split('/').any(|part| part == "..") => {
                self.said = "the folder is a path inside the vault, such as narsil or Notes/narsil".to_string();
                return Act::Nothing;
            }
            Row::Folder => cfg.folder = text.trim_matches('/').to_string(),
            Row::Wait => match text.trim_end_matches('s').trim().parse::<u64>() {
                Ok(secs) if (1..=120).contains(&secs) => cfg.timeout_secs = secs,
                _ => {
                    self.said = "the wait is a number of seconds, from 1 to 120".to_string();
                    return Act::Nothing;
                }
            },
            Row::Closed => cfg.exclude = text.split(',').map(str::trim).filter(|part| !part.is_empty()).map(String::from).collect(),
            Row::Connection | Row::Memory | Row::GoalNotes | Row::Lookup => {}
        }
        self.typing = None;
        self.said.clear();
        if cfg.vault == self.cfg.vault && cfg.folder == self.cfg.folder && cfg.timeout_secs == self.cfg.timeout_secs && cfg.exclude == self.cfg.exclude {
            return Act::Nothing;
        }
        self.cfg = cfg.clone();
        self.link = None;
        Act::Keep(cfg)
    }
}

fn yes(on: bool) -> String {
    (if on { "yes" } else { "no" }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(view: &mut VaultView, code: KeyCode) -> Act {
        view.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn type_in(view: &mut VaultView, text: &str) {
        while view.typing.as_ref().is_some_and(|t| !t.is_empty()) {
            press(view, KeyCode::Backspace);
        }
        for c in text.chars() {
            press(view, KeyCode::Char(c));
        }
    }

    fn view() -> VaultView {
        let cfg = ObsidianConfig { vault: "/home/me/nas/Vault".into(), ..Default::default() };
        VaultView::new(cfg, vec![PathBuf::from("/home/me/Local Vault")])
    }

    #[test]
    fn the_first_row_looks_again_and_r_does_from_anywhere() {
        let mut v = view();
        v.link = Some(Link::default());
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Look);
        assert!(v.link.is_none() && v.lines()[0].ends_with("looking…"));
        press(&mut v, KeyCode::End);
        assert_eq!(press(&mut v, KeyCode::Char('r')), Act::Look);
    }

    #[test]
    fn a_setting_is_typed_and_kept_or_left_as_it_was() {
        let mut v = view();
        press(&mut v, KeyCode::Down);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert_eq!(v.typing.as_deref(), Some("/home/me/nas/Vault"));
        // Letters are text while typing, not keys of the window.
        type_in(&mut v, "/qr");
        assert_eq!(v.typing.as_deref(), Some("/qr"));
        // Tab offers a vault the Obsidian app knows.
        press(&mut v, KeyCode::Tab);
        assert_eq!(v.typing.as_deref(), Some("/home/me/Local Vault"));
        match press(&mut v, KeyCode::Enter) {
            Act::Keep(cfg) => assert_eq!(cfg.vault, "/home/me/Local Vault"),
            other => panic!("{other:?}"),
        }
        assert!(v.typing.is_none());

        // Escape leaves it as it was.
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "/elsewhere");
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Nothing);
        assert_eq!(v.cfg.vault, "/home/me/Local Vault");
        // Enter with nothing changed keeps nothing.
        press(&mut v, KeyCode::Enter);
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
    }

    #[test]
    fn what_cannot_be_a_wait_or_a_folder_is_not_kept() {
        let mut v = view();
        v.sel = ROWS.iter().position(|r| *r == Row::Wait).unwrap();
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "soon");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert!(v.typing.is_some() && v.said.contains("1 to 120"));
        type_in(&mut v, "10");
        assert!(matches!(press(&mut v, KeyCode::Enter), Act::Keep(cfg) if cfg.timeout_secs == 10));

        v.sel = ROWS.iter().position(|r| *r == Row::Folder).unwrap();
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "../outside");
        assert_eq!(press(&mut v, KeyCode::Enter), Act::Nothing);
        assert_eq!(v.cfg.folder, "narsil");
    }

    #[test]
    fn a_switch_is_thrown_with_enter_and_closed_parts_are_a_list() {
        let mut v = view();
        v.sel = ROWS.iter().position(|r| *r == Row::Lookup).unwrap();
        assert!(matches!(press(&mut v, KeyCode::Enter), Act::Keep(cfg) if !cfg.lookup));
        v.sel = ROWS.iter().position(|r| *r == Row::Closed).unwrap();
        press(&mut v, KeyCode::Enter);
        type_in(&mut v, "Journal, Areas/Health ,");
        assert!(matches!(press(&mut v, KeyCode::Enter), Act::Keep(cfg) if cfg.exclude == vec!["Journal".to_string(), "Areas/Health".to_string()]));
        assert_eq!(press(&mut v, KeyCode::Esc), Act::Close);
    }
}
