//! What the window has for being an application on a desktop and not a page:
//! the themes it shares with the TUI, images and files brought to it, links
//! opened in the browser, a word from the system when it is not being looked
//! at, and its size kept from one opening to the next.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::attach;
use crate::config::{Config, Paths};
use crate::tui::theme::{self, Rgb};

// ---- themes -------------------------------------------------------------------

/// The name the window gives the theme the TUI calls `terminal`: neither lays a
/// theme of narsil's over what the system already chose.
pub(super) const SYSTEM: &str = "system";

fn css((r, g, b): Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// How bright a colour is to the eye, 0 to 1.
fn luma((r, g, b): Rgb) -> f64 {
    (0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64) / 255.0
}

/// Every theme the TUI has, as the colours the window's stylesheet is written
/// in. The first is the system's own light and dark, which sets none of them.
pub(super) fn themes() -> Vec<Value> {
    let mut all = vec![json!({ "name": SYSTEM, "about": "the system's own light and dark, and its accent", "colors": {} })];
    all.extend(theme::THEMES.iter().map(|t| {
        json!({
            "name": t.name,
            "about": t.about,
            "light": luma(t.bg) > 0.5,
            "colors": {
                "bg": css(t.bg),
                "text": css(t.fg),
                "soft": css(t.dim),
                "accent": css(t.accent),
                "good": css(t.green),
                "bad": css(t.red),
                "busy": css(t.yellow),
                "on-accent": if luma(t.accent) > 0.6 { "#000000" } else { "#ffffff" },
            },
        })
    }));
    all
}

/// The window's name for the theme the configuration holds.
pub(super) fn theme_kept(paths: &Paths) -> String {
    let kept = Config::load(paths).map(|c| c.tui.theme).unwrap_or_default();
    if theme::find(&kept).is_some() { kept.trim().to_lowercase() } else { SYSTEM.to_string() }
}

/// A theme by what was typed for it, if there is one.
pub(super) fn theme_named(typed: &str) -> Option<String> {
    let typed = typed.trim().to_lowercase();
    if typed == SYSTEM || typed == theme::TERMINAL {
        return Some(SYSTEM.to_string());
    }
    theme::find(&typed).map(|t| t.name.to_string())
}

/// Keep a theme: the TUI and the window have one between them, in config.toml.
pub(super) fn keep_theme(paths: &Paths, name: &str) -> Result<()> {
    let mut cfg = Config::load(paths)?;
    cfg.tui.theme = if name == SYSTEM { theme::TERMINAL.to_string() } else { name.to_string() };
    cfg.save(paths)
}

// ---- images and files ------------------------------------------------------------

/// An image as the composer shows it before it is sent, and a conversation after.
fn image(path: &Path) -> Result<Value> {
    let size = std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?.len();
    if size > attach::MAX_IMAGE_BYTES {
        bail!("{} is too big an image to send", attach::show(path));
    }
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let Some(media) = attach::image_type(&bytes) else { bail!("{} is not a PNG, JPEG, GIF or WebP image", attach::show(path)) };
    Ok(json!({
        "image": true,
        "path": path.to_string_lossy(),
        "shown": attach::show(path),
        "url": format!("data:{media};base64,{}", crate::util::base64(&bytes)),
    }))
}

/// An image pasted into the window, written where the TUI writes the ones pasted into it.
pub(super) fn keep_image(paths: &Paths, bytes: &[u8]) -> Result<Value> {
    let path = crate::tui::clipimage::write_image(&paths.runtime_dir.join("clips"), bytes)?;
    image(&path)
}

/// The image on the clipboard, asked of the system: for when a paste brought the window nothing.
pub(super) async fn clipboard_image(paths: &Paths) -> Result<Value> {
    let path = crate::tui::clipimage::read_image(&paths.runtime_dir.join("clips")).await?;
    image(&path)
}

/// Files dropped on the window: an image goes with the message, and anything else
/// is named by its path, for the agent to read with its tools.
pub(super) fn adopt(paths: &[String]) -> Vec<Value> {
    paths
        .iter()
        .map(|p| {
            let path = PathBuf::from(p);
            if path.is_file() && attach::is_image(&path) {
                image(&path).unwrap_or_else(|e| json!({ "error": format!("{e:#}") }))
            } else {
                json!({ "image": false, "path": p, "shown": attach::show(&path), "dir": path.is_dir() })
            }
        })
        .collect()
}

/// An image a message marks, to be shown in the conversation.
pub(super) fn thumb(path: &str) -> Result<Value> {
    let path = PathBuf::from(path);
    if !attach::is_image(&path) {
        bail!("{} is not an image", attach::show(&path));
    }
    image(&path)
}

/// What is sent for a message with images: its text, with a mark for each image after it.
pub(super) fn with_marks(text: &str, images: &[String]) -> String {
    let marks: Vec<String> = images.iter().map(|p| attach::mark(Path::new(p))).filter(|m| !text.contains(m.as_str())).collect();
    match (text.trim().is_empty(), marks.is_empty()) {
        (_, true) => text.to_string(),
        (true, false) => marks.join(" "),
        (false, false) => format!("{}\n{}", text.trim_end(), marks.join(" ")),
    }
}

// ---- the system ---------------------------------------------------------------------

/// Run a program of the system's and let it go: nothing waits on it but the thread that reaps it.
fn hand_to(program: &str, args: &[&str]) -> Result<()> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("{program} could not be run"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// A directory, chosen in the system's own window for choosing one, which opens at
/// `from`. None: none was chosen, or there is no asking (`NARSIL_UI_QUIET`).
pub(super) async fn choose_directory(app: &tauri::AppHandle, from: &str) -> Option<String> {
    use tauri::Manager;
    if std::env::var_os("NARSIL_UI_QUIET").is_some() {
        return None;
    }
    let mut dialog = rfd::AsyncFileDialog::new().set_title("Work in a directory").set_can_create_directories(true);
    if Path::new(from).is_dir() {
        dialog = dialog.set_directory(from);
    }
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&window);
    }
    dialog.pick_folder().await.map(|chosen| chosen.path().to_string_lossy().into_owned())
}

/// Open a link where links are opened. Only what a browser or a mail program is for.
pub(super) fn open_link(url: &str) -> Result<()> {
    let url = url.trim();
    if !["https://", "http://", "mailto:"].iter().any(|scheme| url.starts_with(scheme)) || url.chars().any(char::is_control) {
        bail!("the window only opens web and mail links");
    }
    hand_to(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }, &[url])
}

/// Open a file in whatever the system opens such files with. It is a file that is
/// opened, and one that is there: not a link of some kind, and not a program, which
/// on a Mac "opening" would run. A program is shown in its folder.
pub(super) fn open_file(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let about = std::fs::metadata(path).map_err(|_| anyhow::anyhow!("{} is not a file that is there", path.display()))?;
    if !path.is_absolute() || !about.is_file() {
        bail!("{} is not a file to open", path.display());
    }
    let whole = path.to_string_lossy();
    if cfg!(target_os = "macos") {
        let runs = about.permissions().mode() & 0o111 != 0 || path.extension().is_some_and(|ext| ["command", "tool", "app", "terminal", "workflow", "scpt", "action"].iter().any(|kind| ext.eq_ignore_ascii_case(kind)));
        if runs { hand_to("open", &["-R", &whole]) } else { hand_to("open", &[&whole]) }
    } else {
        hand_to("xdg-open", &[&whole])
    }
}

/// Open a note in Obsidian itself, which answers to links of its own kind.
pub(super) fn open_in_obsidian(path: &Path) -> Result<()> {
    let mut link = String::from("obsidian://open?path=");
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            link.push(byte as char);
        } else {
            link.push_str(&format!("%{byte:02X}"));
        }
    }
    hand_to(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }, &[&link])
}

/// What was written, as it reads with its marks taken off: a notification shows letters, not markdown.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        // [words](where) is its words.
        let link = (c == '[').then(|| rest[1..].split_once("](")).flatten().filter(|(words, _)| !words.contains(['[', '\n']));
        if let Some((words, end, after)) = link.and_then(|(words, after)| Some((words, after.find(')')?, after))) {
            out.push_str(words);
            rest = &after[end + 1..];
            continue;
        }
        if !matches!(c, '*' | '`' | '#') {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A word from the system, for when the window is not the one being looked at.
/// It is the system's own notifier that is asked, so nothing is added to narsil
/// for it; where there is none, nothing is said. `NARSIL_UI_QUIET` keeps it silent.
pub(super) fn notify(title: &str, body: &str) {
    if std::env::var_os("NARSIL_UI_QUIET").is_some() {
        return;
    }
    let _ = if cfg!(target_os = "macos") {
        // The words are written into the script as words, in quotes they cannot close:
        // given as arguments, ones that begin with a dash would be read as options.
        hand_to("osascript", &["-e", &format!("display notification {} with title {}", in_quotes(body), in_quotes(title))])
    } else {
        // After `--` nothing is an option, whatever it begins with.
        hand_to("notify-send", &["--app-name=narsil", "--icon=narsil", "--", title, body])
    };
}

/// Words as AppleScript writes them: in quotes, with the two marks that mean
/// something inside quotes written so that they do not, and on one line.
fn in_quotes(words: &str) -> String {
    let mut quoted = String::from("\"");
    for c in words.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            c if c.is_control() => quoted.push(' '),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

// ---- the window's size ---------------------------------------------------------------

fn size_file(paths: &Paths) -> PathBuf {
    paths.state_dir.join("window.json")
}

/// The size the window was when it was last closed, in the units it is asked for in.
pub(super) fn size_kept(paths: &Paths) -> Option<(f64, f64)> {
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(size_file(paths)).ok()?).ok()?;
    let (w, h) = (kept["width"].as_f64()?, kept["height"].as_f64()?);
    (w >= 640.0 && h >= 420.0 && w <= 10_000.0 && h <= 10_000.0).then_some((w, h))
}

pub(super) fn keep_size(paths: &Paths, width: f64, height: f64) {
    let _ = std::fs::write(size_file(paths), json!({ "width": width, "height": height }).to_string());
}

/// A Linux desktop finds a window's icon and its place in the dock by the name
/// the program gives itself, which is otherwise the name of the file it was run
/// from: `narsil-desktop` would not be found under `narsil.desktop`. Whatever
/// the file is called, the application is narsil.
#[cfg(target_os = "linux")]
pub fn name_the_application() {
    unsafe extern "C" {
        fn g_set_prgname(name: *const std::ffi::c_char);
    }
    // GLib copies the name, and is linked wherever the window is.
    unsafe { g_set_prgname(c"narsil".as_ptr()) }
}

#[cfg(not(target_os = "linux"))]
pub fn name_the_application() {}

/// Started from an icon, a program is given the desktop's PATH, which is a
/// short one: nothing a shell profile adds is on it (Homebrew, ~/.cargo/bin).
/// The daemon the window may start, and the commands the window itself runs,
/// are to find what a terminal would. So, with no terminal, the login shell is
/// asked for its PATH, and given five seconds to say. A shell that does not say
/// (it is slow to start, or it is not one that reads `"$PATH"`) leaves the PATH
/// as it was, with the usual places for installed programs added to it.
pub fn path_of_the_shell() {
    use std::io::{IsTerminal, Read};
    if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
        return;
    }
    let path = said_by_the_shell().unwrap_or_else(|| {
        let now = std::env::var("PATH").unwrap_or_default();
        with_the_usual_places(&now, &std::env::var("HOME").unwrap_or_default(), &|dir| Path::new(dir).is_dir())
    });
    // Nothing else is running yet: this is before the window and its threads.
    unsafe { std::env::set_var("PATH", path) };

    fn said_by_the_shell() -> Option<String> {
        let shell = std::env::var_os("SHELL").filter(|shell| Path::new(shell).is_absolute())?;
        let mut asked = std::process::Command::new(shell)
            .args(["-l", "-i", "-c", "printf '\\n<narsil-path>%s</narsil-path>\\n' \"$PATH\""])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        // What it prints is read as it comes, on a thread of its own: a profile may leave
        // something running that holds the pipe open long after the shell has said its PATH.
        let mut out = asked.stdout.take()?;
        let (tell, told) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut some = [0u8; 4096];
            while let Ok(n) = out.read(&mut some) {
                if n == 0 || tell.send(some[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut said = Vec::new();
        let path = loop {
            let text = String::from_utf8_lossy(&said);
            if let Some(path) = path_said(&text) {
                break Some(path.to_string());
            }
            if text.contains("</narsil-path>") {
                break None;
            }
            match told.recv_timeout(until.saturating_duration_since(std::time::Instant::now())) {
                Ok(more) => said.extend(more),
                Err(_) => break None,
            }
        };
        let _ = asked.kill();
        let _ = asked.wait();
        path
    }
}

/// The PATH in what a shell printed, between the marks it was asked to put
/// round it: a profile may print things of its own before and after. A PATH
/// begins with a directory; a shell that does not read `"$PATH"` as one says
/// something else, which is not taken for one.
fn path_said(said: &str) -> Option<&str> {
    let (_, rest) = said.rsplit_once("<narsil-path>")?;
    let (path, _) = rest.split_once("</narsil-path>")?;
    let path = path.trim();
    path.starts_with('/').then_some(path)
}

/// A PATH with the places programs are usually installed to added to its end, where
/// they are on this machine and not on it already.
fn with_the_usual_places(path: &str, home: &str, there: &dyn Fn(&str) -> bool) -> String {
    let mut dirs: Vec<String> = path.split(':').filter(|dir| !dir.is_empty()).map(String::from).collect();
    let mut usual = vec!["/opt/homebrew/bin".to_string(), "/usr/local/bin".to_string(), "/home/linuxbrew/.linuxbrew/bin".to_string()];
    if !home.is_empty() {
        usual.extend([format!("{home}/.cargo/bin"), format!("{home}/.local/bin")]);
    }
    for dir in usual {
        if !dirs.contains(&dir) && there(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(":")
}

/// Say something in a window of the system's own, and wait for it to be read. For what
/// goes wrong before there is a window to say it in, when narsil was started from an
/// icon and has no terminal to print to.
pub fn tell(text: &str) {
    if std::env::var_os("NARSIL_UI_QUIET").is_some() {
        return;
    }
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("narsil").set_description(text).set_buttons(rfd::MessageButtons::Ok).show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_taken_only_from_a_shell_that_said_one() {
        assert_eq!(path_said("welcome!\n<narsil-path>/usr/bin:/bin</narsil-path>\nbye"), Some("/usr/bin:/bin"));
        // A shell that does not read "$PATH" prints the words it was given.
        assert_eq!(path_said("\n<narsil-path>$PATH</narsil-path>\n"), None);
        assert_eq!(path_said("<narsil-path></narsil-path>"), None);
        assert_eq!(path_said("<narsil-path>/usr/bin"), None);
    }

    #[test]
    fn the_usual_places_are_added_where_they_exist() {
        let there = |dir: &str| matches!(dir, "/opt/homebrew/bin" | "/usr/local/bin" | "/home/me/.cargo/bin");
        assert_eq!(with_the_usual_places("/usr/bin:/usr/local/bin", "/home/me", &there), "/usr/bin:/usr/local/bin:/opt/homebrew/bin:/home/me/.cargo/bin");
        assert_eq!(with_the_usual_places("", "", &there), "/opt/homebrew/bin:/usr/local/bin");
    }

    #[test]
    fn words_in_a_script_stay_words() {
        assert_eq!(in_quotes("Tide tables"), "\"Tide tables\"");
        // Nothing said can close the quotes it is in, or begin a line of its own.
        assert_eq!(in_quotes(r#"a "b" \ c"#), r#""a \"b\" \\ c""#);
        assert_eq!(in_quotes("one\ntwo\r"), "\"one two \"");
        assert_eq!(in_quotes(r#"-e do shell script "x""#), r#""-e do shell script \"x\"""#);
    }

    #[test]
    fn only_a_file_that_is_there_is_opened() {
        assert!(open_file(Path::new("/no/such/file")).is_err());
        assert!(open_file(Path::new("/dev/null")).is_err());
        assert!(open_file(Path::new("/tmp")).is_err());
        assert!(open_file(Path::new("https://example.org")).is_err());
    }

    #[test]
    fn a_notification_reads_as_words_not_markdown() {
        assert_eq!(plain("All **good** here."), "All good here.");
        assert_eq!(plain("See [the docs](https://example.com/docs) for `it`."), "See the docs for it.");
        assert_eq!(plain("## Done\n\nTwo things."), "Done Two things.");
        assert_eq!(plain("a [b] c (d)"), "a [b] c (d)");
    }

    #[test]
    fn every_theme_of_the_tui_is_one_of_the_windows_after_the_systems_own() {
        let all = themes();
        assert_eq!(all[0]["name"], SYSTEM);
        assert_eq!(all.len(), theme::THEMES.len() + 1);
        for t in &all[1..] {
            for key in ["bg", "text", "soft", "accent", "good", "bad", "busy", "on-accent"] {
                let c = t["colors"][key].as_str().unwrap_or("");
                assert!(c.len() == 7 && c.starts_with('#'), "{} of {} is {c:?}", key, t["name"]);
            }
        }
        // Text on the accent is whichever of black and white can be read on it.
        let amber = all.iter().find(|t| t["name"] == "gruvbox-light").unwrap();
        assert_eq!(amber["light"], true);
    }

    #[test]
    fn the_terminals_own_colours_are_the_systems_own_here() {
        assert_eq!(theme_named("terminal").as_deref(), Some(SYSTEM));
        assert_eq!(theme_named(" Nord ").as_deref(), Some("nord"));
        assert_eq!(theme_named("no-such"), None);
    }

    #[test]
    fn images_are_marked_after_the_text_and_only_once() {
        assert_eq!(with_marks("look", &[]), "look");
        let marked = with_marks("look", &["/tmp/a.png".into()]);
        assert!(marked.starts_with("look\n") && attach::marked(&marked) == vec!["/tmp/a.png".to_string()], "{marked}");
        assert_eq!(with_marks(&marked, &["/tmp/a.png".into()]), marked);
        assert_eq!(attach::marked(&with_marks("  ", &["/tmp/a.png".into(), "/tmp/b.png".into()])).len(), 2);
    }

    #[test]
    fn only_web_and_mail_links_are_opened() {
        for bad in ["file:///etc/passwd", "javascript:alert(1)", "/bin/sh", "https://x\n--help", ""] {
            assert!(open_link(bad).is_err(), "{bad:?} was let through");
        }
    }

    #[test]
    fn the_shells_path_is_read_from_among_whatever_else_it_printed() {
        assert_eq!(path_said("welcome back\n\n<narsil-path>/opt/bin:/usr/bin</narsil-path>\nbye\n"), Some("/opt/bin:/usr/bin"));
        assert_eq!(path_said("<narsil-path></narsil-path>"), None);
        assert_eq!(path_said("no marks here"), None);
    }
}
