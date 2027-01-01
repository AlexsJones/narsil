//! Files given to a session from outside the conversation: a file dragged
//! onto the terminal, and the images sent to the model with a message.
//!
//! A terminal has no drop event. It pastes the path of what was dropped,
//! quoted or escaped the way its shell would want it, or as a `file://` URL.
//! [`dropped`] tells such a paste from pasted text. An image among them goes
//! into the input as an `[image: path]` mark ([`mark`]), which is what sends
//! it: the marks still in the text when it is sent ([`marked`]) name the
//! images that go with it, so deleting a mark takes its image back out.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::types::Block;
use crate::util::{expand_tilde, home};

/// The largest image sent, as the bytes of its file. Anthropic takes 5 MB
/// of base64 for one image, which is three quarters of that in the file.
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024 * 3 / 4;

/// The most images one message carries.
pub const MAX_IMAGES: usize = 20;

/// The most paths one paste is read as. Past this it is pasted text.
const MAX_DROPPED: usize = 50;

const MARK_OPEN: &str = "[image: ";

/// The media type of an image a model can be sent, read from the first
/// bytes of the file and not from its name.
pub fn image_type(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Whether the file at `path` is an image a model can be sent.
pub fn is_image(path: &Path) -> bool {
    let mut head = [0u8; 12];
    let Ok(mut file) = std::fs::File::open(path) else { return false };
    let mut read = 0;
    while read < head.len() {
        match file.read(&mut head[read..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n,
        }
    }
    image_type(&head[..read]).is_some()
}

/// Read an image from disk as the block that carries it to the model.
pub fn load(path: &Path) -> Result<Block> {
    let shown = show(path);
    let meta = std::fs::metadata(path).with_context(|| format!("cannot read the image {shown}"))?;
    if !meta.is_file() {
        bail!("{shown} is not a file");
    }
    if meta.len() > MAX_IMAGE_BYTES {
        bail!(
            "the image {shown} is {:.1} MB; the largest that can be sent is {:.1} MB",
            meta.len() as f64 / 1e6,
            MAX_IMAGE_BYTES as f64 / 1e6
        );
    }
    let bytes = std::fs::read(path).with_context(|| format!("cannot read the image {shown}"))?;
    let Some(media_type) = image_type(&bytes) else {
        bail!("{shown} is not a PNG, JPEG, GIF or WebP image");
    };
    Ok(Block::Image {
        media_type: media_type.to_string(),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        bytes: bytes.len() as u64,
        data: crate::util::base64(&bytes),
    })
}

/// Read every image a message names. Too many, or one that cannot be sent,
/// fails the whole message: it is not sent with some of its images missing.
pub fn load_all(paths: &[String]) -> Result<Vec<Block>> {
    if paths.len() > MAX_IMAGES {
        bail!("{} images in one message; the most is {MAX_IMAGES}", paths.len());
    }
    paths.iter().map(|p| load(&expand_tilde(p))).collect()
}

/// Images that were sent themselves and not by path, held to what one on disk is.
pub fn sent(pictures: &[crate::proto::Picture]) -> Result<Vec<Block>> {
    if pictures.len() > MAX_IMAGES {
        bail!("{} images in one message; the most is {MAX_IMAGES}", pictures.len());
    }
    pictures
        .iter()
        .map(|p| {
            let name = p.name.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("image").to_string();
            let bytes = crate::util::unbase64(&p.data).with_context(|| format!("the image {name} did not arrive whole"))?;
            if bytes.len() as u64 > MAX_IMAGE_BYTES {
                bail!("the image {name} is {:.1} MB; the largest that can be sent is {:.1} MB", bytes.len() as f64 / 1e6, MAX_IMAGE_BYTES as f64 / 1e6);
            }
            let Some(media_type) = image_type(&bytes) else { bail!("{name} is not a PNG, JPEG, GIF or WebP image") };
            Ok(Block::Image { media_type: media_type.to_string(), name, bytes: bytes.len() as u64, data: crate::util::base64(&bytes) })
        })
        .collect()
}

/// A path as the input shows it: under the home directory, from `~`.
pub fn show(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// The mark that sends the image at `path` with the message it is in.
pub fn mark(path: &Path) -> String {
    format!("{MARK_OPEN}{}]", show(path))
}

/// The images a message's text marks, in order, each once.
pub fn marked(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(MARK_OPEN) {
        rest = &rest[at + MARK_OPEN.len()..];
        let Some(end) = rest.find(']') else { break };
        // A mark is on one line; a bracket left open is not one.
        let inside = &rest[..end];
        if let Some(line_end) = inside.find('\n') {
            rest = &rest[line_end..];
            continue;
        }
        let path = expand_tilde(inside.trim()).to_string_lossy().into_owned();
        if !inside.trim().is_empty() && !out.contains(&path) {
            out.push(path);
        }
        rest = &rest[end + 1..];
    }
    out
}

/// What a paste of dropped files puts in the input: a mark for each image,
/// the path itself for anything else (the agent reads those with its tools).
pub fn as_input(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for path in paths {
        if path.is_file() && is_image(path) {
            out.push_str(&mark(path));
        } else {
            out.push_str(&show(path));
        }
        out.push(' ');
    }
    out
}

/// The files a paste names, if it is the paths of dropped files and nothing
/// else: every word must be an absolute path to something that exists.
pub fn dropped(paste: &str) -> Option<Vec<PathBuf>> {
    let text = paste.trim();
    if text.is_empty() || text.len() > 64 * 1024 {
        return None;
    }
    // A terminal that pastes the path as it is, spaces and all.
    if !text.contains('\n')
        && let Some(path) = existing(text)
    {
        return Some(vec![path]);
    }
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        for word in words(line)? {
            out.push(existing(&word)?);
            if out.len() > MAX_DROPPED {
                return None;
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One pasted word as a path, if something is there.
fn existing(word: &str) -> Option<PathBuf> {
    let path = match word.strip_prefix("file://") {
        Some(url) => {
            // `file:///path` or `file://localhost/path`.
            let path = url.strip_prefix("localhost").unwrap_or(url);
            PathBuf::from(percent_decode(path)?)
        }
        None => expand_tilde(word),
    };
    (path.is_absolute() && path.exists()).then_some(path)
}

/// Split a line the way a shell would: quotes group, a backslash keeps the
/// next character. `None` for a quote left open, which no path paste has.
fn words(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => word.push(chars.next()?),
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                started = true;
                word.push(chars.next()?);
            }
            c if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        out.push(word);
    }
    Some(out)
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("narsil-attach-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn images_are_known_by_their_first_bytes_not_their_names() {
        assert_eq!(image_type(PNG), Some("image/png"));
        assert_eq!(image_type(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(image_type(b"GIF89a.."), Some("image/gif"));
        assert_eq!(image_type(b"RIFF\x10\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"RIFF\x10\0\0\0WAVEfmt "), None);
        assert_eq!(image_type(b"%PDF-1.7"), None);
        assert_eq!(image_type(b""), None);

        let d = dir("sniff");
        std::fs::write(d.join("notes.png"), "not an image").unwrap();
        std::fs::write(d.join("shot.dat"), PNG).unwrap();
        assert!(!is_image(&d.join("notes.png")));
        assert!(is_image(&d.join("shot.dat")));
        assert!(!is_image(&d.join("missing.png")));
    }

    #[test]
    fn a_paste_of_paths_is_a_drop_and_anything_else_is_text() {
        let d = dir("drop");
        let plain = d.join("a.png");
        let spaced = d.join("my shot.png");
        std::fs::write(&plain, PNG).unwrap();
        std::fs::write(&spaced, PNG).unwrap();
        let (p, s) = (plain.to_string_lossy().into_owned(), spaced.to_string_lossy().into_owned());

        assert_eq!(dropped(&p), Some(vec![plain.clone()]));
        assert_eq!(dropped(&format!("  {p}\n")), Some(vec![plain.clone()]));
        // The ways terminals write a path with a space in it.
        assert_eq!(dropped(&s), Some(vec![spaced.clone()]), "as it is");
        assert_eq!(dropped(&s.replace(' ', "\\ ")), Some(vec![spaced.clone()]), "escaped");
        assert_eq!(dropped(&format!("'{s}'")), Some(vec![spaced.clone()]), "single quotes");
        assert_eq!(dropped(&format!("\"{s}\"")), Some(vec![spaced.clone()]), "double quotes");
        assert_eq!(dropped(&format!("file://{}", s.replace(' ', "%20"))), Some(vec![spaced.clone()]), "a URL");
        assert_eq!(dropped(&format!("file://localhost{p}")), Some(vec![plain.clone()]));
        // Several at once, on a line or a line each.
        assert_eq!(dropped(&format!("{p} '{s}'")), Some(vec![plain.clone(), spaced.clone()]));
        assert_eq!(dropped(&format!("{p}\n{}\n", s.replace(' ', "\\ "))), Some(vec![plain.clone(), spaced.clone()]));
        // A directory can be dropped too.
        assert_eq!(dropped(&d.to_string_lossy()), Some(vec![d.clone()]));

        // Text that is not all paths to things that exist is pasted as it came.
        assert_eq!(dropped(""), None);
        assert_eq!(dropped("fix the login page"), None);
        assert_eq!(dropped(&format!("look at {p}")), None);
        assert_eq!(dropped(&format!("{p} and more")), None);
        assert_eq!(dropped(&d.join("missing.png").to_string_lossy()), None);
        assert_eq!(dropped("a.png"), None, "a relative path is a word");
        assert_eq!(dropped(&format!("'{p}")), None, "a quote left open");
    }

    #[test]
    fn dropped_images_become_marks_and_other_files_stay_paths() {
        let d = dir("input");
        let image = d.join("shot.png");
        let text = d.join("notes.md");
        std::fs::write(&image, PNG).unwrap();
        std::fs::write(&text, "# notes").unwrap();
        let input = as_input(&[image.clone(), text.clone(), d.clone()]);
        assert_eq!(input, format!("{} {} {} ", mark(&image), show(&text), show(&d)));
        // Only the image is sent; the file and the directory are for the agent to read.
        assert_eq!(marked(&input), vec![image.to_string_lossy().into_owned()]);
    }

    #[test]
    fn the_marks_left_in_the_text_are_the_images_sent() {
        let a = mark(Path::new("/tmp/a.png"));
        let b = mark(Path::new("/tmp/my shot.png"));
        assert_eq!(marked(&format!("compare {a} with {b} please")), ["/tmp/a.png", "/tmp/my shot.png"]);
        assert_eq!(marked(&format!("{a} {a}")), ["/tmp/a.png"], "each image once");
        assert_eq!(marked("no images here [1]"), Vec::<String>::new());
        assert_eq!(marked("[image: ]"), Vec::<String>::new());
        assert_eq!(marked("[image: /tmp/a.png"), Vec::<String>::new(), "a mark left open");
        assert_eq!(marked("[image: /tmp/a\n.png] [image: /tmp/b.png]"), ["/tmp/b.png"]);
        // Under the home directory a mark is written from ~, and read back whole.
        let at_home = home().join("Pictures/x.png");
        assert!(mark(&at_home).starts_with("[image: ~/"));
        assert_eq!(marked(&mark(&at_home)), [at_home.to_string_lossy().into_owned()]);
    }

    #[test]
    fn an_image_is_loaded_whole_or_refused() {
        let d = dir("load");
        let image = d.join("shot.png");
        std::fs::write(&image, PNG).unwrap();
        let Block::Image { media_type, name, bytes, data } = load(&image).unwrap() else { panic!("an image block") };
        assert_eq!((media_type.as_str(), name.as_str(), bytes), ("image/png", "shot.png", PNG.len() as u64));
        assert_eq!(data, crate::util::base64(PNG));

        std::fs::write(d.join("notes.png"), "text").unwrap();
        let err = load(&d.join("notes.png")).unwrap_err().to_string();
        assert!(err.contains("not a PNG, JPEG, GIF or WebP"), "{err}");
        assert!(load(&d.join("missing.png")).is_err());
        assert!(load(&d).unwrap_err().to_string().contains("not a file"));

        let big = d.join("big.png");
        let mut bytes = PNG.to_vec();
        bytes.resize(MAX_IMAGE_BYTES as usize + 1, 0);
        std::fs::write(&big, bytes).unwrap();
        let err = load(&big).unwrap_err().to_string();
        assert!(err.contains("the largest that can be sent"), "{err}");

        let many: Vec<String> = (0..=MAX_IMAGES).map(|_| image.to_string_lossy().into_owned()).collect();
        assert!(load_all(&many).unwrap_err().to_string().contains("the most is"));
        assert_eq!(load_all(&many[..2]).unwrap().len(), 2);
    }
}
