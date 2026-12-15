//! Images sent with a message, checked through a running daemon: that an
//! image marked in the text reaches the model, stays in the transcript, and
//! is kept from a client that only shows its name; and that a model that
//! reads no images is sent their names and carries on.

mod common;

use common::{Narsil, script};
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR-not-a-whole-picture";

/// The blocks of every user message in a session, as stored.
fn user_blocks(narsil: &Narsil, session: &str) -> Vec<Value> {
    narsil
        .column("SELECT blocks FROM messages WHERE session_id = ?1 AND role = 'user' AND kind = 'message' ORDER BY id", &[session])
        .iter()
        .flat_map(|b| serde_json::from_str::<Vec<Value>>(b).unwrap())
        .collect()
}

#[test]
fn an_image_marked_in_the_text_is_sent_and_kept() {
    let narsil = Narsil::new();
    let dir = narsil.dir("x");
    let image = dir.join("my shot.png");
    std::fs::write(&image, PNG).unwrap();

    let asked = format!("what is in [image: {}]?\n\n{}", image.display(), script(&["!images"]));
    let session = narsil.ask(&dir, &asked);
    // The model was sent the image itself: its name, what kind it is, and all of it.
    let encoded = PNG.len().div_ceil(3) * 4;
    assert!(session.said.contains(&format!("my shot.png image/png {encoded}")), "{}", session.said);

    // The transcript holds it, before the text that asks about it.
    let blocks = user_blocks(&narsil, &session.id);
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["media_type"], "image/png");
    assert_eq!(blocks[0]["name"], "my shot.png");
    assert_eq!(blocks[0]["bytes"], PNG.len());
    assert_eq!(blocks[0]["data"].as_str().unwrap().len(), encoded);
    assert_eq!(blocks[1]["type"], "text");

    // It is sent again with the next request, and not a second time for being there.
    let again = narsil.ask_again(&session, &dir, "!images");
    assert_eq!(again.said.matches("my shot.png image/png").count(), 1, "{}", again.said);

    // A client is told of the image and not handed its bytes.
    let got = narsil.request(json!({ "op": "session_get", "id": session.id })).unwrap();
    let shown: Vec<&Value> = got["messages"].as_array().unwrap().iter().flat_map(|m| m["blocks"].as_array().unwrap()).filter(|b| b["type"] == "image").collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["name"], "my shot.png");
    assert_eq!(shown[0]["data"], "");
}

#[test]
fn a_message_is_not_sent_without_an_image_it_names() {
    let narsil = Narsil::new();
    let dir = narsil.dir("x");
    std::fs::write(dir.join("notes.png"), "these are notes").unwrap();

    let (ok, said) = narsil.try_run(&dir, &["run", "--auto", &format!("see [image: {}]", dir.join("gone.png").display())]);
    assert!(!ok && said.contains("cannot read the image"), "{said}");
    let (ok, said) = narsil.try_run(&dir, &["run", "--auto", &format!("see [image: {}]", dir.join("notes.png").display())]);
    assert!(!ok && said.contains("not a PNG, JPEG, GIF or WebP"), "{said}");
    // Nothing of either reached a transcript or was left waiting.
    assert_eq!(narsil.text("SELECT COUNT(*) FROM messages", &[]), "0");
    assert_eq!(narsil.text("SELECT COUNT(*) FROM pending_inputs", &[]), "0");
}

#[test]
fn a_model_that_reads_no_images_is_sent_their_names_and_carries_on() {
    let narsil = Narsil::new();
    let dir = narsil.dir("x");
    let image = dir.join("shot.png");
    std::fs::write(&image, PNG).unwrap();

    // `mock/blind` refuses any request with an image in it.
    let asked = format!("what is in [image: {}]?\n\n{}", image.display(), script(&["!images"]));
    let said = narsil.ok(&dir, &["run", "--auto", "--model", "mock/blind", &asked]);
    assert!(said.contains("no images"), "the request was not made again without them:\n{said}");
    let session = narsil.text("SELECT id FROM sessions ORDER BY created_at DESC LIMIT 1", &[]);
    narsil.wait("the refusal to be logged", || narsil.log().contains("did not accept the images"));

    // The image is still in the transcript, for a model that can read it.
    assert_eq!(user_blocks(&narsil, &session)[0]["type"], "image");
    // And the session goes on: the next request is not refused for what is behind it.
    let said = narsil.ok(&dir, &["run", "--auto", "--session", &session, &script(&["!say still here"])]);
    assert!(said.contains("still here"), "{said}");
}
