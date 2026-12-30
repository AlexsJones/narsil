//! Copy text to the system clipboard from inside the terminal, using OSC 52: an
//! escape sequence the terminal itself acts on, so it works the same on macOS and
//! Linux, locally or over SSH, in terminals that accept it (Ghostty, iTerm2, kitty,
//! Alacritty, most modern Linux terminals).

use std::io::Write;

/// The OSC 52 sequence that sets the clipboard (`c`) to `text`. The terminator is
/// BEL (0x07) rather than ST (`ESC \`): BEL is the form xterm introduced and the
/// one every terminal we target accepts, and it is one byte shorter.
pub fn osc52_sequence(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64_encode(text.as_bytes()))
}

/// Write `text` to the clipboard by sending its OSC 52 sequence to stdout. The
/// sequence moves no cursor and draws nothing, so it does not disturb the frame.
pub fn write_clipboard(text: &str) -> std::io::Result<()> {
    // A test that clicks must not reach the clipboard of whoever is running it.
    if cfg!(test) {
        return Ok(());
    }
    let mut out = std::io::stdout().lock();
    out.write_all(osc52_sequence(text).as_bytes())?;
    out.flush()
}

/// Standard base64 (RFC 4648, `+` and `/`, `=` padding).
fn base64_encode(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_4648_vectors() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ];
        for (plain, encoded) in cases {
            assert_eq!(base64_encode(plain.as_bytes()), encoded, "encoding {plain:?}");
        }
    }

    #[test]
    fn base64_uses_the_standard_alphabet_for_high_bits() {
        // 0xfb 0xff encodes to "-_8" in the URL-safe alphabet; standard gives "+/8=".
        assert_eq!(base64_encode(&[0xfb, 0xff]), "+/8=");
    }

    #[test]
    fn base64_round_trips_multibyte_utf8() {
        // Non-ASCII block text must reach the clipboard byte-for-byte.
        assert_eq!(base64_encode("héllo ✓".as_bytes()), "aMOpbGxvIOKckw==");
    }

    #[test]
    fn osc52_wraps_the_base64_in_the_clipboard_sequence() {
        assert_eq!(osc52_sequence("foo"), "\x1b]52;c;Zm9v\x07");
        assert_eq!(osc52_sequence(""), "\x1b]52;c;\x07");
    }
}
