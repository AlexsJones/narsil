//! An image copied to the clipboard. A terminal paste is text only, so the
//! pixels never arrive that way. This asks the clipboard itself and writes
//! what it gets to a file the input can mark.
//!
//! The tools can sit there and never answer (a Wayland clipboard with no
//! owner does), so each ask is given up after a short wait. That wait is an
//! error the TUI can say, not a hang.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::attach::{self, image_type};
use crate::util::new_id;

/// How long to wait for a clipboard tool before giving up.
const WAIT: Duration = Duration::from_secs(2);

/// What a model can be sent, preferred first. `image/jpg` is read as JPEG.
const TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Which tool to ask, in the order to try them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    WlPaste,
    Xclip,
    Osascript,
}

impl Reader {
    fn bin(self) -> &'static str {
        match self {
            Reader::WlPaste => "wl-paste",
            Reader::Xclip => "xclip",
            Reader::Osascript => "osascript",
        }
    }
}

/// The tools for this machine, Wayland before X11. An empty list means there
/// is no display clipboard here (SSH, a container, a machine with no session).
pub fn readers(wayland: bool, display: bool, macos: bool) -> Vec<Reader> {
    let mut out = Vec::new();
    if wayland {
        out.push(Reader::WlPaste);
    }
    if display {
        out.push(Reader::Xclip);
    }
    if macos {
        out.push(Reader::Osascript);
    }
    out
}

/// The offered type to ask for, if the clipboard has one a model can be sent.
/// Listed types are one per line, as `wl-paste --list-types` and `xclip -t TARGETS` print them.
pub fn pick_type(listed: &str) -> Option<&'static str> {
    let offered: Vec<String> = listed.lines().map(|l| l.trim().to_ascii_lowercase()).filter(|l| !l.is_empty()).collect();
    for want in TYPES {
        if offered.iter().any(|o| o == want || (*want == "image/jpeg" && o == "image/jpg")) {
            return Some(*want);
        }
    }
    None
}

/// A listed image that is not one a model can be sent (a bitmap, a tiff).
pub fn unsupported_image(listed: &str) -> bool {
    listed.lines().any(|l| {
        let l = l.trim().to_ascii_lowercase();
        l.starts_with("image/") && l != "image/jpg" && !TYPES.contains(&l.as_str())
    })
}

fn extension(media: &str) -> &'static str {
    match media {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// A clipboard tool sometimes appends a newline to bytes that are not text.
fn trim_extra_newline(bytes: &[u8]) -> &[u8] {
    match bytes.strip_suffix(b"\n") {
        Some(rest) if image_type(rest).is_some() => rest,
        _ => bytes,
    }
}

pub fn too_big(len: u64) -> Option<String> {
    if len > attach::MAX_IMAGE_BYTES {
        Some(format!(
            "the clipboard image is {:.1} MB; the largest that can be sent is {:.1} MB",
            len as f64 / 1e6,
            attach::MAX_IMAGE_BYTES as f64 / 1e6
        ))
    } else {
        None
    }
}

/// Write clipboard bytes to `dir` if they are an image that can be sent.
/// The name is the bytes, not whatever the clipboard called them.
pub fn write_image(dir: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let bytes = trim_extra_newline(bytes);
    if bytes.is_empty() {
        bail!("the clipboard has no image");
    }
    if let Some(msg) = too_big(bytes.len() as u64) {
        bail!(msg);
    }
    let Some(media) = image_type(bytes) else {
        bail!("the clipboard is not a PNG, JPEG, GIF or WebP image");
    };
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join(format!("clip-{}.{}", new_id(), extension(media)));
    std::fs::write(&path, bytes).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(path)
}

#[derive(Debug)]
enum Fail {
    /// The program is not installed.
    Missing,
    /// The clipboard answered, and it has no image.
    Empty,
    /// Something else, already a sentence.
    Said(String),
}

/// Read one image from the clipboard and write it under `dir`.
pub async fn read_image(dir: &Path) -> Result<PathBuf> {
    let list = readers(std::env::var_os("WAYLAND_DISPLAY").is_some(), std::env::var_os("DISPLAY").is_some(), cfg!(target_os = "macos"));
    if list.is_empty() {
        bail!("a copied image is on the machine with the display, and this one has neither Wayland nor X11");
    }
    let mut missing = Vec::new();
    let mut note = None;
    for reader in list {
        match fetch(reader, dir).await {
            Ok(bytes) => return write_image(dir, &bytes),
            Err(Fail::Missing) => missing.push(reader.bin()),
            // The clipboard answered. Do not ask the next tool and get a different one.
            Err(Fail::Empty) => bail!("the clipboard has no image"),
            Err(Fail::Said(s)) => note = Some(s),
        }
    }
    if let Some(msg) = note {
        bail!(msg);
    }
    bail!("cannot read an image from the clipboard: {} is not installed", missing.join(" or "));
}

async fn fetch(reader: Reader, dir: &Path) -> Result<Vec<u8>, Fail> {
    match reader {
        Reader::WlPaste => from_types(reader, &["--list-types"], &["--no-newline", "--type"]).await,
        Reader::Xclip => from_types(reader, &["-selection", "clipboard", "-t", "TARGETS", "-o"], &["-selection", "clipboard", "-t"]).await,
        Reader::Osascript => from_osascript(dir).await,
    }
}

/// List the offered types, then dump the one a model can be sent.
/// `dump_prefix` is the arguments before the MIME type; an `-o` is added for xclip.
async fn from_types(reader: Reader, list_args: &[&str], dump_prefix: &[&str]) -> Result<Vec<u8>, Fail> {
    let listed = run(reader.bin(), list_args).await?;
    if !listed.status.success() {
        return Err(if no_image(&listed.stderr) { Fail::Empty } else { Fail::Said(tool_said(reader.bin(), &listed.stderr)) });
    }
    let text = String::from_utf8_lossy(&listed.stdout);
    let Some(mime) = pick_type(&text) else {
        return Err(if unsupported_image(&text) {
            Fail::Said("the clipboard image is not a PNG, JPEG, GIF or WebP".into())
        } else {
            Fail::Empty
        });
    };
    let mut args = dump_prefix.to_vec();
    args.push(mime);
    if reader == Reader::Xclip {
        args.push("-o");
    }
    let dumped = run(reader.bin(), &args).await?;
    if !dumped.status.success() {
        return Err(if no_image(&dumped.stderr) { Fail::Empty } else { Fail::Said(tool_said(reader.bin(), &dumped.stderr)) });
    }
    if dumped.stdout.is_empty() {
        return Err(Fail::Empty);
    }
    Ok(dumped.stdout)
}

fn no_image(stderr: &[u8]) -> bool {
    let s = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    s.contains("nothing is copied") || s.contains("no selection") || s.contains("no suitable type") || s.contains("not available")
}

fn tool_said(bin: &str, stderr: &[u8]) -> String {
    let s = String::from_utf8_lossy(stderr);
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("it failed");
    format!("{bin}: {line}")
}

#[derive(Debug)]
struct Ran {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn run(program: &str, args: &[&str]) -> Result<Ran, Fail> {
    let mut cmd = Command::new(program);
    // What the tool says is what is wanted: left unpiped, it would go to the terminal narsil is
    // drawn on and none of it would be read here.
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = match cmd.spawn() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(Fail::Missing),
        Err(e) => return Err(Fail::Said(format!("cannot run {program}: {e}"))),
        Ok(child) => child,
    };
    match timeout(WAIT, child.wait_with_output()).await {
        Err(_) => Err(Fail::Said(format!("reading the clipboard timed out ({program} did not answer)"))),
        Ok(Err(e)) => Err(Fail::Said(format!("cannot run {program}: {e}"))),
        Ok(Ok(out)) => Ok(Ran { status: out.status, stdout: out.stdout, stderr: out.stderr }),
    }
}

/// macOS keeps a copied picture as a pasteboard PNG. The script writes that
/// file; the path is an argument, not part of the script, so a space in it
/// is still one path.
const OSASCRIPT: &str = r#"on run argv
    set outPath to item 1 of argv
    try
        set imgData to the clipboard as «class PNGf»
    on error
        return "no-image"
    end try
    set fileRef to open for access (POSIX file outPath) with write permission
    set eof fileRef to 0
    write imgData to fileRef
    close access fileRef
    return "ok"
end run
"#;

async fn from_osascript(dir: &Path) -> Result<Vec<u8>, Fail> {
    std::fs::create_dir_all(dir).map_err(|e| Fail::Said(format!("cannot create {}: {e}", dir.display())))?;
    let path = dir.join(format!("clip-raw-{}.png", new_id()));
    let mut cmd = Command::new("osascript");
    cmd.arg("-").arg(&path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(Fail::Missing),
        Err(e) => return Err(Fail::Said(format!("cannot run osascript: {e}"))),
        Ok(child) => child,
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(OSASCRIPT.as_bytes()).await;
    }
    let out = match timeout(WAIT, child.wait_with_output()).await {
        Err(_) => return Err(Fail::Said("reading the clipboard timed out (osascript did not answer)".into())),
        Ok(Err(e)) => return Err(Fail::Said(format!("cannot run osascript: {e}"))),
        Ok(Ok(out)) => out,
    };
    let said = String::from_utf8_lossy(&out.stdout);
    if said.contains("no-image") || !out.status.success() {
        let _ = std::fs::remove_file(&path);
        return Err(if said.contains("no-image") { Fail::Empty } else { Fail::Said(tool_said("osascript", &out.stderr)) });
    }
    let bytes = std::fs::read(&path).map_err(|e| Fail::Said(format!("cannot read {}: {e}", path.display())))?;
    let _ = std::fs::remove_file(&path);
    if bytes.is_empty() {
        return Err(Fail::Empty);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0";

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("narsil-clip-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_clipboard_image_is_written_by_its_bytes() {
        let d = dir("write");
        let path = write_image(&d, PNG).unwrap();
        assert_eq!(path.extension().unwrap(), "png");
        assert_eq!(std::fs::read(&path).unwrap(), PNG);
        assert!(path.starts_with(&d));

        let jpeg = write_image(&d, &[0xff, 0xd8, 0xff, 0xe0]).unwrap();
        assert_eq!(jpeg.extension().unwrap(), "jpg");
        let gif = write_image(&d, b"GIF89a....").unwrap();
        assert_eq!(gif.extension().unwrap(), "gif");
        let webp = write_image(&d, b"RIFF\x10\0\0\0WEBPVP8 ").unwrap();
        assert_eq!(webp.extension().unwrap(), "webp");

        // A tool that appends a newline does not get that byte into the file.
        let padded = write_image(&d, b"\x89PNG\r\n\x1a\n\0\0\n").unwrap();
        assert_eq!(std::fs::read(&padded).unwrap(), PNG);
    }

    #[test]
    fn an_empty_or_unusable_clipboard_is_an_error() {
        let d = dir("bad");
        let empty = write_image(&d, b"").unwrap_err().to_string();
        assert!(empty.contains("no image"), "{empty}");
        let text = write_image(&d, b"hello").unwrap_err().to_string();
        assert!(text.contains("not a PNG, JPEG, GIF or WebP"), "{text}");
        let big = too_big(attach::MAX_IMAGE_BYTES + 1).unwrap();
        assert!(big.contains("largest"), "{big}");
        assert!(too_big(attach::MAX_IMAGE_BYTES).is_none());
    }

    #[test]
    fn the_offered_type_is_one_a_model_can_be_sent() {
        assert_eq!(pick_type("text/plain\nimage/png\n"), Some("image/png"));
        assert_eq!(pick_type("image/jpeg\nimage/png"), Some("image/png"), "png is preferred");
        assert_eq!(pick_type("IMAGE/JPEG"), Some("image/jpeg"));
        assert_eq!(pick_type("image/jpg"), Some("image/jpeg"));
        assert_eq!(pick_type("text/plain\ntext/html"), None);
        assert_eq!(pick_type(""), None);
        assert!(unsupported_image("image/bmp\ntext/plain"));
        assert!(!unsupported_image("image/png"));
        assert!(!unsupported_image("text/plain"));
    }

    #[test]
    fn readers_follow_the_display_and_not_a_guess() {
        assert_eq!(readers(true, false, false), vec![Reader::WlPaste]);
        assert_eq!(readers(false, true, false), vec![Reader::Xclip]);
        assert_eq!(readers(true, true, false), vec![Reader::WlPaste, Reader::Xclip]);
        assert_eq!(readers(false, false, true), vec![Reader::Osascript]);
        assert!(readers(false, false, false).is_empty(), "no display, nothing to ask");
    }

    #[test]
    fn the_macos_script_asks_for_a_png_and_says_when_there_is_none() {
        assert!(OSASCRIPT.contains("«class PNGf»"));
        assert!(OSASCRIPT.contains("no-image"));
        assert!(OSASCRIPT.contains("item 1 of argv"), "the path is an argument, not spliced in");
    }

    #[tokio::test]
    async fn what_a_tool_says_is_read_and_not_left_on_the_terminal() {
        let ran = run("sh", &["-c", "printf 'image/png\\n'; printf 'a word' >&2"]).await.unwrap();
        assert!(ran.status.success());
        assert_eq!(pick_type(&String::from_utf8_lossy(&ran.stdout)), Some("image/png"));
        assert_eq!(ran.stderr, b"a word");
    }

    #[tokio::test]
    async fn a_missing_tool_is_an_error_not_a_panic() {
        let err = run("narsil-no-such-clip-tool", &[]).await.unwrap_err();
        assert!(matches!(err, Fail::Missing), "{err:?}");
    }
}
