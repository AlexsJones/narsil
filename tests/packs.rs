//! Packs through the built binary and a running daemon: a pack in a local git
//! repository, with a stand-in stdio server, is added, trusted, used, updated,
//! found tampered with, and removed.

mod common;

use std::path::Path;
use std::process::Command;

use common::Narsil;
use serde_json::json;

/// The pack's server: `sites` answers with a view, `site` with text. What it
/// is asked is written to $LOG, which the manifest points into the pack.
const SERVER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$LOG"
  # The request's own id, not one in a tool's arguments.
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"acme","version":"1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"sites","description":"The sites in a stage.","inputSchema":{"type":"object","properties":{"stage":{"type":"string"}}},"annotations":{"readOnlyHint":true}},{"name":"site","description":"One site.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"sites"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"2 sites"}],"structuredContent":{"narsil.view":1,"title":"Sites","columns":["Site","Racks"],"rows":[{"cells":["osl1",12],"status":"ok","open":{"tool":"site","input":{"id":"osl1"}}},{"cells":["glo1",3],"status":"bad"}]}}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"osl1: 12 racks"}]}}\n' "$id" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
  esac
done
"#;

const MANIFEST: &str = r#"
name = "acme"
description = "Acme's own"

[mcp.servers.inv]
command = "${PACK}/server.sh"
env = { LOG = "${PACK}/asked.log" }

[[commands]]
name = "/sites"
args = "<stage>"
does = "the sites in a stage"
tool = "sites"
input = { stage = "$1" }

[context]
files = ["context/acme.md"]
"#;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("running git");
    assert!(out.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The pack's repository, with one commit.
fn make_pack(base: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let src = base.join("acme-pack");
    std::fs::create_dir_all(src.join("context")).unwrap();
    std::fs::write(src.join("pack.toml"), MANIFEST).unwrap();
    std::fs::write(src.join("server.sh"), SERVER).unwrap();
    std::fs::set_permissions(src.join("server.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(src.join("context/acme.md"), "A site is one of Acme's data centres.\n").unwrap();
    std::fs::write(src.join(".gitignore"), "asked.log\n").unwrap();
    git(&src, &["init", "--quiet", "-b", "main"]);
    git(&src, &["add", "."]);
    git(&src, &["commit", "--quiet", "-m", "first"]);
    src
}

#[test]
fn a_pack_is_added_trusted_used_updated_and_removed() {
    let narsil = Narsil::new();
    let cwd = narsil.dir("work");
    let src = make_pack(narsil.home().parent().unwrap());
    let source = src.to_string_lossy().into_owned();
    let clone = narsil.home().join("data/packs/acme");

    // Nothing is trusted without asking, and with no terminal there is nobody to ask.
    let (fine, said) = narsil.try_run(&cwd, &["pack", "add", &source]);
    assert!(!fine && said.contains("pass --yes"), "{said}");
    assert!(said.contains("acme-inv") && said.contains("/sites <stage>") && said.contains("context/acme.md"), "what it will run is shown first: {said}");
    assert!(!clone.exists(), "a pack not trusted is not kept");
    assert!(said.contains(&format!("{}/server.sh", clone.display())) && !said.contains(".adding-"), "paths as they will be once kept: {said}");

    let added = narsil.ok(&cwd, &["pack", "add", &source, "--yes"]);
    assert!(added.contains("added the acme pack"), "{added}");
    let first = git(&src, &["rev-parse", "HEAD"]);
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains(&format!("acme  on  {}", &first[..10])) && listed.contains("command  /sites <stage>"), "{listed}");

    // The pack's server is offered beside config.toml's own, and never written into it.
    narsil.ok(&cwd, &["mcp", "add", "other", "--no-check", "--", "/bin/cat"]);
    let config = std::fs::read_to_string(narsil.home().join("config/config.toml")).unwrap();
    assert!(config.contains("[mcp.servers.other]") && !config.contains("acme"), "{config}");
    let servers = narsil.ok(&cwd, &["mcp", "list"]);
    assert!(servers.lines().any(|l| l.starts_with("acme-inv") && l.contains("from the acme pack")), "{servers}");
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "disable", "acme-inv"]);
    assert!(!fine && said.contains("comes from the acme pack"), "{said}");
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "rm", "acme-inv"]);
    assert!(!fine && said.contains("narsil pack remove acme"), "{said}");

    // A command's call, as the TUI makes it: the view comes back whole.
    narsil.start();
    let answer = narsil.request(json!({"op": "mcp_call", "server": "acme-inv", "tool": "sites", "input": {"stage": "stg"}})).unwrap();
    assert_eq!(answer["is_error"], false, "{answer}");
    assert_eq!(answer["structured"]["narsil.view"], 1, "{answer}");
    assert_eq!(answer["structured"]["rows"][0]["open"]["tool"], "site", "{answer}");
    // Opening a row is a call to the same server with what the row says.
    let row = &answer["structured"]["rows"][0]["open"];
    let opened = narsil.request(json!({"op": "mcp_call", "server": "acme-inv", "tool": row["tool"], "input": row["input"]})).unwrap();
    assert_eq!(opened["text"], "osl1: 12 racks", "{opened}");
    let asked = std::fs::read_to_string(clone.join("asked.log")).unwrap();
    assert!(asked.contains(r#""arguments":{"stage":"stg"}"#), "{asked}");
    let refused = narsil.request(json!({"op": "mcp_action", "name": "acme-inv", "action": "remove"})).unwrap_err();
    assert!(refused.contains("comes from the acme pack"), "{refused}");

    // Its context is in every session's instructions, and its tools are offered.
    let s = narsil.ask(&cwd, "!say hello");
    let prompt = s.prompt();
    assert!(prompt.contains("# From the acme pack (context/acme.md)\nA site is one of Acme's data centres."), "{prompt}");

    // An update shows what changed and moves what is trusted.
    std::fs::write(src.join("context/acme.md"), "A site is one of Acme's data centres, by its code.\n").unwrap();
    git(&src, &["commit", "--quiet", "-am", "say what a site is called"]);
    let second = git(&src, &["rev-parse", "HEAD"]);
    let updated = narsil.ok(&cwd, &["pack", "update", "acme", "--yes"]);
    assert!(updated.contains("say what a site is called") && updated.contains(&second[..10]), "{updated}");
    assert!(narsil.ok(&cwd, &["pack", "list"]).contains(&format!("acme  on  {}", &second[..10])));
    assert!(narsil.ok(&cwd, &["pack", "update", "acme", "--yes"]).contains("up to date"));

    // A clone moved behind narsil's back is not used, from when the configuration is next read.
    git(&clone, &["-c", "advice.detachedHead=false", "checkout", "--quiet", &first]);
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains("not in use") && listed.contains("was trusted"), "{listed}");
    narsil.request(json!({"op": "reload"})).unwrap();
    assert!(!narsil.ok(&cwd, &["mcp", "list"]).contains("acme-inv"), "nor are its servers");
    git(&clone, &["-c", "advice.detachedHead=false", "checkout", "--quiet", &second]);

    narsil.ok(&cwd, &["pack", "disable", "acme"]);
    assert!(narsil.ok(&cwd, &["pack", "list"]).contains("acme  off"));
    assert!(!narsil.ok(&cwd, &["mcp", "list"]).contains("acme-inv"));
    narsil.ok(&cwd, &["pack", "enable", "acme"]);

    let removed = narsil.ok(&cwd, &["pack", "remove", "acme"]);
    assert!(removed.contains("removed the acme pack"), "{removed}");
    assert!(!clone.exists());
    assert!(narsil.ok(&cwd, &["pack", "list"]).contains("no packs added"));
    narsil.stop();
}
