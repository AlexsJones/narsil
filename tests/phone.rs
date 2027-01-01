//! The phone gateway, checked from the phone's end: a WebSocket to a running
//! daemon, which says who it is and then speaks the protocol of the socket.

mod common;

use std::time::Duration;

use common::{Narsil, script};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message as Frame;

struct Phone {
    ws: WebSocketStream<TcpStream>,
    next: u64,
    /// What was pushed while an answer was being waited for.
    pushed: Vec<Value>,
}

impl Phone {
    /// Connect and say this first. What came back is the second part.
    async fn arrive(port: u16, hello: Value) -> (Phone, Value) {
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.expect("the gateway is listening");
        let (ws, _) = tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/"), tcp).await.expect("a websocket");
        let mut phone = Phone { ws, next: 1, pushed: Vec::new() };
        phone.ws.send(Frame::text(hello.to_string())).await.unwrap();
        let said = phone.hear().await.expect("an answer to the greeting");
        (phone, said)
    }

    /// The next thing said, or None once it has been hung up on.
    async fn hear(&mut self) -> Option<Value> {
        loop {
            match tokio::time::timeout(Duration::from_secs(20), self.ws.next()).await.expect("nothing was said in time") {
                Some(Ok(Frame::Text(t))) => return Some(serde_json::from_str(&t).unwrap()),
                Some(Ok(Frame::Close(_))) | Some(Err(_)) | None => return None,
                Some(Ok(_)) => {}
            }
        }
    }

    async fn call(&mut self, cmd: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.ws.send(Frame::text(json!({ "id": id, "cmd": cmd }).to_string())).await.unwrap();
        loop {
            let v = self.hear().await.expect("still connected");
            if v["reply"]["id"] == id {
                let r = &v["reply"];
                return if r["ok"] == true { Ok(r["data"].clone()) } else { Err(r["error"].as_str().unwrap().to_string()) };
            }
            self.pushed.push(v["push"].clone());
        }
    }

    /// Wait for an event of this type, from among those already pushed or to come.
    async fn event(&mut self, kind: &str) -> Value {
        loop {
            if let Some(at) = self.pushed.iter().position(|e| e["event"]["type"] == kind) {
                return self.pushed.remove(at);
            }
            let v = self.hear().await.expect("still connected");
            self.pushed.push(v["push"].clone());
        }
    }
}

/// A narsil that phones can reach, and the port it is reached at.
fn reachable() -> (Narsil, u16) {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let narsil = Narsil::with(|_, config| config.set("phone", "port", &port.to_string()));
    let said = narsil.ok(&narsil.dir("x"), &["phone", "on", "--no-serve"]);
    assert!(said.contains(&format!("127.0.0.1:{port}")) && said.contains("tailscale serve --bg"), "{said}");
    (narsil, port)
}

/// Pair as the app does, with what the QR code says.
async fn pair(narsil: &Narsil, port: u16, name: &str) -> (Phone, String) {
    let said = narsil.ok(&narsil.dir("x"), &["phone", "pair", "--host", "mac.example.ts.net"]);
    let link = said.split_whitespace().find(|w| w.starts_with("narsil://pair?")).expect("the link is printed");
    assert!(link.contains("host=mac.example.ts.net") && link.contains(&format!("port={port}")), "{link}");
    let code = link.split("code=").nth(1).unwrap();
    let (phone, said) = Phone::arrive(port, json!({ "protocol": 1, "code": code, "name": name })).await;
    assert_eq!(said["ok"], true, "{said}");
    assert!(said["computer"].as_str().is_some_and(|c| !c.is_empty()));
    (phone, said["token"].as_str().unwrap().to_string())
}

#[tokio::test]
async fn only_a_phone_that_was_paired_gets_in_and_only_until_it_is_forgotten() {
    let (narsil, port) = reachable();
    for (hello, why) in [
        (json!({ "protocol": 1, "token": "0".repeat(64) }), "unpaired"),
        (json!({ "protocol": 1 }), "unpaired"),
        (json!({ "protocol": 1, "code": "0".repeat(32) }), "code"),
        (json!({ "protocol": 2, "token": "x" }), "protocol"),
        (json!({ "id": 1, "cmd": { "op": "status" } }), "protocol"),
        (json!("hi"), "hello"),
    ] {
        let (mut stranger, said) = Phone::arrive(port, hello.clone()).await;
        assert_eq!((&said["ok"], said["why"].as_str()), (&json!(false), Some(why)), "{hello}");
        assert!(stranger.hear().await.is_none(), "{hello} is hung up on");
    }

    let (mut phone, token) = pair(&narsil, port, "Test phone").await;
    assert!(phone.call(json!({ "op": "ping" })).await.unwrap()["version"].is_string());
    // The token is for coming back with, and no new one is given.
    let (mut again, said) = Phone::arrive(port, json!({ "protocol": 1, "token": token })).await;
    assert_eq!((&said["ok"], &said["token"]), (&json!(true), &Value::Null));
    assert!(narsil.ok(&narsil.dir("x"), &["phone"]).contains("Test phone  connected"));

    narsil.ok(&narsil.dir("x"), &["phone", "forget", "test phone"]);
    assert!(phone.hear().await.is_none() && again.hear().await.is_none(), "both are hung up on at once");
    let (_, said) = Phone::arrive(port, json!({ "protocol": 1, "token": token })).await;
    assert_eq!(said["why"], "unpaired");
}

#[tokio::test]
async fn turned_off_it_hangs_up_and_stops_listening() {
    let (narsil, port) = reachable();
    let (mut phone, token) = pair(&narsil, port, "p").await;
    narsil.ok(&narsil.dir("x"), &["phone", "off"]);
    assert!(phone.hear().await.is_none());
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    let (ok, said) = narsil.try_run(&narsil.dir("x"), &["phone", "pair", "--host", "h"]);
    assert!(!ok && said.contains("phone on"), "{said}");
    // Those that were paired still are.
    narsil.ok(&narsil.dir("x"), &["phone", "on", "--no-serve"]);
    assert_eq!(Phone::arrive(port, json!({ "protocol": 1, "token": token })).await.1["ok"], true);
}

#[tokio::test]
async fn a_phone_reads_a_session_sends_to_it_and_catches_up() {
    let (narsil, port) = reachable();
    let dir = narsil.dir("project");
    let session = narsil.ask(&dir, "the first thing");
    let (mut phone, token) = pair(&narsil, port, "p").await;

    let list = phone.call(json!({ "op": "session_list" })).await.unwrap();
    assert_eq!(list[0]["id"], session.id);
    assert_eq!((&list[0]["running"], &list[0]["asking"], &list[0]["cwd"]), (&json!(false), &json!(0), &json!(dir)));
    let found = phone.call(json!({ "op": "session_search", "query": "first thing" })).await.unwrap();
    assert_eq!(found[0]["session"]["id"], session.id);

    phone.call(json!({ "op": "attach", "id": session.id })).await.unwrap();
    let whole = phone.call(json!({ "op": "session_read", "id": session.id })).await.unwrap();
    let ids = |v: &Value| v["messages"].as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap()).collect::<Vec<_>>();
    let all = ids(&whole);
    assert!(all.len() >= 2 && whole["more"] == false);
    let last = phone.call(json!({ "op": "session_read", "id": session.id, "limit": 1 })).await.unwrap();
    assert_eq!((ids(&last), &last["more"]), (vec![all[all.len() - 1]], &json!(true)));
    let earlier = phone.call(json!({ "op": "session_read", "id": session.id, "before": all[all.len() - 1] })).await.unwrap();
    assert_eq!(ids(&earlier), all[..all.len() - 1]);

    // Away while something more is said, and back.
    drop(phone);
    narsil.ask_again(&session, &dir, "the second thing");
    let (mut phone, _) = Phone::arrive(port, json!({ "protocol": 1, "token": token })).await;
    let missed = phone.call(json!({ "op": "session_read", "id": session.id, "after": all[all.len() - 1] })).await.unwrap();
    assert!(!ids(&missed).is_empty() && missed["messages"].to_string().contains("the second thing") && !missed["messages"].to_string().contains("the first thing"));

    // A picture goes as itself, and a path to one does not go.
    phone.call(json!({ "op": "attach", "id": session.id })).await.unwrap();
    let png = "iVBORw0KGgoAAAANSUhEUg==";
    phone.call(json!({ "op": "send", "session": session.id, "text": script(&["!images"]), "pictures": [{ "name": "shot.png", "data": png }] })).await.unwrap();
    loop {
        let m = phone.event("message").await;
        if m["event"]["msg"]["role"] == "assistant" {
            assert!(m.to_string().contains("shot.png image/png 24"), "{m}");
            break;
        }
    }
    let no = phone.call(json!({ "op": "send", "session": session.id, "text": "x", "images": [dir.join("a.png")] })).await.unwrap_err();
    assert!(no.contains("pictures"), "{no}");
    let no = phone.call(json!({ "op": "send", "session": session.id, "text": "x", "pictures": [{ "name": "a.png", "data": "AAEC" }] })).await.unwrap_err();
    assert!(no.contains("not a PNG"), "{no}");
}

#[tokio::test]
async fn a_phone_hears_of_a_question_wherever_it_is_asked_and_answers_it() {
    let (narsil, port) = reachable();
    let dir = narsil.dir("project");
    let (mut phone, _) = pair(&narsil, port, "p").await;
    let made = phone.call(json!({ "op": "session_create", "cwd": dir })).await.unwrap();
    let sid = made["session"]["id"].as_str().unwrap().to_string();
    // It is not attached to the session, as an app on its first page is not.
    phone.call(json!({ "op": "send", "session": sid, "text": script(&["!tool bash {\"command\": \"touch made-by-phone\"}", "done"]) })).await.unwrap();
    let asked = phone.event("approval").await;
    assert_eq!(asked["root"], sid);

    let waiting = phone.call(json!({ "op": "approvals" })).await.unwrap();
    assert_eq!((&waiting[0]["root"], &waiting[0]["tool"], &waiting[0]["id"]), (&json!(sid), &json!("bash"), &asked["event"]["id"]));
    assert_eq!(phone.call(json!({ "op": "session_list" })).await.unwrap()[0]["asking"], 1);

    let id = asked["event"]["id"].clone();
    for cmd in [
        json!({ "op": "approve", "id": id, "decision": "always" }),
        json!({ "op": "set_mode", "session": sid, "mode": "auto" }),
        json!({ "op": "shell", "session": null, "place": dir, "command": "id", "id": "1", "auth_sock": "" }),
        json!({ "op": "phone_pair" }),
    ] {
        let no = phone.call(cmd.clone()).await.unwrap_err();
        assert!(no.contains("at the computer"), "{cmd}: {no}");
    }
    assert!(!dir.join("made-by-phone").exists());
    phone.call(json!({ "op": "approve", "id": id, "decision": "allow" })).await.unwrap();
    phone.event("approval_done").await;
    for _ in 0..100 {
        if dir.join("made-by-phone").exists() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the command that was allowed did not run");
}

#[tokio::test]
async fn a_phone_renames_a_session_and_deletes_one_that_is_not_at_work() {
    let (narsil, port) = reachable();
    let dir = narsil.dir("project");
    let (mut phone, _) = pair(&narsil, port, "p").await;
    let made = phone.call(json!({ "op": "session_create", "cwd": dir })).await.unwrap();
    let sid = made["session"]["id"].as_str().unwrap().to_string();
    phone.call(json!({ "op": "send", "session": sid, "text": script(&["!bash touch x", "!say done"]) })).await.unwrap();
    let asked = phone.event("approval").await;
    phone.call(json!({ "op": "session_rename", "id": sid, "title": " A better name\nand more" })).await.unwrap();
    assert_eq!(phone.call(json!({ "op": "session_list" })).await.unwrap()[0]["title"], "A better name");
    assert!(phone.call(json!({ "op": "session_rename", "id": sid, "title": " " })).await.is_err());

    let no = phone.call(json!({ "op": "session_delete", "id": sid })).await.unwrap_err();
    assert!(no.contains("at work"), "{no}");
    phone.call(json!({ "op": "approve", "id": asked["event"]["id"], "decision": "deny" })).await.unwrap();
    for _ in 0..100 {
        if phone.call(json!({ "op": "session_delete", "id": sid })).await.is_ok() {
            assert_eq!(phone.call(json!({ "op": "session_list" })).await.unwrap(), json!([]));
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the session was not deleted once it had stopped");
}

#[tokio::test]
async fn the_computer_is_told_which_phones_are_connected_and_the_session_each_is_in() {
    let (narsil, port) = reachable();
    let dir = narsil.dir("project");
    let session = narsil.ask(&dir, "the first thing");
    let (mut phone, _) = pair(&narsil, port, "Alex's phone").await;

    // Connected, and in no session yet.
    let now = phone.call(json!({ "op": "status" })).await.unwrap();
    assert_eq!(now["phones"], json!([{ "name": "Alex's phone", "session": "", "root": "" }]));

    // The session it opens is where it is: by a part of the id too, as one is given.
    phone.call(json!({ "op": "attach", "id": &session.id[..8] })).await.unwrap();
    let now = phone.call(json!({ "op": "status" })).await.unwrap();
    assert_eq!(now["phones"], json!([{ "name": "Alex's phone", "session": session.id, "root": session.id }]));

    // A second phone is listed beside it; one that has gone is not listed at all.
    let (mut other, _) = pair(&narsil, port, "Tablet").await;
    let now = other.call(json!({ "op": "status" })).await.unwrap();
    assert_eq!(now["phones"].as_array().map(Vec::len), Some(2), "{now}");
    drop(phone);
    for _ in 0..50 {
        let now = other.call(json!({ "op": "status" })).await.unwrap();
        if now["phones"] == json!([{ "name": "Tablet", "session": "", "root": "" }]) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the phone that left is still listed");
}
