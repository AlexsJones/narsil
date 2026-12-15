//! Provider-neutral conversation model. Every provider adapter maps to and from
//! these types, and the store persists them verbatim, so a transcript written
//! under one backend can be replayed under another.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Marker key the adapters put in a tool call's input when the model emitted
/// arguments that were not valid JSON. The tool runner answers such calls with
/// an error result instead of executing them.
pub const INVALID_JSON_KEY: &str = "__invalid_json__";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Assistant => "assistant",
        }
    }
    pub fn parse(s: &str) -> Role {
        if s == "assistant" { Role::Assistant } else { Role::User }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Block {
    Text {
        text: String,
    },
    /// Model reasoning. `signature` is only present for providers that sign
    /// their reasoning (Anthropic); such blocks are replayed unchanged.
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
        /// Provider-specific data that must be echoed with the call
        /// (for example Gemini thought signatures).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<Value>,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    /// An image the user sent with a message. `data` is the file in base64;
    /// it is empty in the copy a client is sent, which shows only the name.
    Image {
        media_type: String,
        #[serde(default)]
        name: String,
        /// The size of the file.
        #[serde(default)]
        bytes: u64,
        #[serde(default)]
        data: String,
    },
    /// A provider-specific block kept verbatim and replayed only to the
    /// provider that produced it.
    Raw {
        provider: String,
        json: Value,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Self {
        Message { role: Role::User, blocks: vec![Block::Text { text: text.into() }] }
    }

    /// Concatenated text blocks.
    pub fn text(&self) -> String {
        blocks_text(&self.blocks)
    }
}

/// What stands in for an image where only text can go: a model that takes
/// no images, a summary of the conversation.
pub fn image_placeholder(name: &str) -> String {
    format!("[the image {name} was attached here; it is not shown to this model]")
}

/// What an image is counted as where a prompt is sized by its length: about
/// 1,500 tokens, near the most a backend charges for one. Its base64 is a
/// thousand times that and says nothing of what it costs.
pub const IMAGE_CHARS: usize = 6000;

/// The length of these blocks as a prompt is sized by, an image counted as
/// [`IMAGE_CHARS`] and not by its bytes.
pub fn blocks_chars(blocks: &[Block]) -> usize {
    let whole = serde_json::to_string(blocks).map(|s| s.len()).unwrap_or(0);
    let (images, data) = blocks.iter().fold((0, 0), |(n, len), b| match b {
        Block::Image { data, .. } => (n + 1, len + data.len()),
        _ => (n, len),
    });
    whole - data + images * IMAGE_CHARS
}

/// Whether any of these messages carries an image.
pub fn has_images(msgs: &[Message]) -> bool {
    msgs.iter().any(|m| m.blocks.iter().any(|b| matches!(b, Block::Image { .. })))
}

/// Put text where each image was, for a model that takes none.
pub fn without_images(msgs: &mut [Message]) {
    for m in msgs {
        for b in &mut m.blocks {
            if let Block::Image { name, .. } = b {
                *b = Block::Text { text: image_placeholder(name) };
            }
        }
    }
}

pub fn blocks_text(blocks: &[Block]) -> String {
    let mut out = String::new();
    for b in blocks {
        if let Block::Text { text } = b {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(text);
        }
    }
    out
}

/// What kind of row a stored message is. Everything is sent to the model as a
/// normal user/assistant turn; the kind only affects display and bookkeeping.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MsgKind {
    /// Ordinary turn: user input, model output, tool results.
    Message,
    /// Harness-authored user turn (goal continuation, truncation notice).
    Note,
    /// Start of a new context epoch: the summary that replaces earlier turns.
    Compaction,
}

impl MsgKind {
    pub fn as_str(self) -> &'static str {
        match self {
            MsgKind::Message => "message",
            MsgKind::Note => "note",
            MsgKind::Compaction => "compaction",
        }
    }
    pub fn parse(s: &str) -> MsgKind {
        match s {
            "note" => MsgKind::Note,
            "compaction" => MsgKind::Compaction,
            _ => MsgKind::Message,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct StoredMessage {
    pub id: i64,
    pub role: Role,
    pub kind: MsgKind,
    pub blocks: Vec<Block>,
    pub created_at: i64,
}

impl StoredMessage {
    pub fn to_message(&self) -> Message {
        Message { role: self.role, blocks: self.blocks.clone() }
    }

    /// The message as a client is sent it: an image's bytes stay with the
    /// daemon, since a client shows its name and nothing else.
    pub fn for_client(mut self) -> Self {
        for b in &mut self.blocks {
            if let Block::Image { data, .. } = b {
                data.clear();
            }
        }
        self
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Usage {
    /// Input tokens that were neither read from a cache nor written to one.
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    /// The backend reported no counts: these are narsil's own estimate.
    pub estimated: bool,
}

impl Usage {
    /// Tokens the next request will carry at minimum: this request's whole
    /// prompt plus what the model just produced.
    pub fn context_tokens(&self) -> i64 {
        self.input + self.cache_read + self.cache_write + self.output
    }
}

/// A tool as advertised to the model.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(data: &str) -> Block {
        Block::Image { media_type: "image/png".into(), name: "shot.png".into(), bytes: 3, data: data.into() }
    }

    #[test]
    fn a_model_that_takes_no_images_is_sent_text_where_they_were() {
        let mut msgs = vec![Message { role: Role::User, blocks: vec![image("AAEC"), Block::Text { text: "what is this?".into() }] }, Message::user_text("more")];
        assert!(has_images(&msgs));
        without_images(&mut msgs);
        assert!(!has_images(&msgs));
        assert_eq!(msgs[0].blocks.len(), 2, "the turn keeps its shape");
        assert!(matches!(&msgs[0].blocks[0], Block::Text { text } if text.contains("shot.png")));
        assert_eq!(msgs[1], Message::user_text("more"));
    }

    #[test]
    fn an_image_is_sized_as_an_image_and_not_by_its_bytes() {
        let text = [Block::Text { text: "what is this?".into() }];
        let small = [image("AAEC"), text[0].clone()];
        let large = [image(&"A".repeat(4_000_000)), text[0].clone()];
        // A megabyte more of picture is not a megabyte more of prompt.
        assert_eq!(blocks_chars(&small), blocks_chars(&large));
        assert!(blocks_chars(&small) > blocks_chars(&text) + IMAGE_CHARS);
        assert!(blocks_chars(&large) < 2 * IMAGE_CHARS);
    }

    #[test]
    fn a_client_is_sent_an_image_without_its_bytes_and_older_transcripts_still_read() {
        let stored = StoredMessage { id: 1, role: Role::User, kind: MsgKind::Message, blocks: vec![image("AAEC"), Block::Text { text: "hi".into() }], created_at: 0 };
        let sent = stored.for_client();
        assert_eq!(sent.blocks[0], image(""));
        assert_eq!(sent.blocks[1], Block::Text { text: "hi".into() });
        // What a client is sent reads back, with the image named and empty.
        let wire = serde_json::to_string(&sent.blocks).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Block>>(&wire).unwrap(), sent.blocks);
        let bare: Block = serde_json::from_str(r#"{"type":"image","media_type":"image/png"}"#).unwrap();
        assert!(matches!(bare, Block::Image { ref name, bytes: 0, ref data, .. } if name.is_empty() && data.is_empty()));
    }
}
