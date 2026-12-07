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
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"sites","description":"The sites in a stage.","inputSchema":{"type":"object","properties":{"stage":{"type":"string"}}},"annotations":{"readOnlyHint":true}},{"name":"site","description":"One site.","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}},{"name":"wipe","description":"Wipe a site.","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"sites"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"2 sites"}],"structuredContent":{"narsil.view":1,"title":"Sites","columns":["Site","Racks"],"rows":[{"cells":["ald1",12],"status":"ok","open":{"tool":"site","input":{"id":"ald1"}}},{"cells":["brk1",3],"status":"bad"}]}}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"ald1: 12 racks"}]}}\n' "$id" ;;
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
    assert_eq!(opened["text"], "ald1: 12 racks", "{opened}");
    let asked = std::fs::read_to_string(clone.join("asked.log")).unwrap();
    assert!(asked.contains(r#""arguments":{"stage":"stg"}"#), "{asked}");
    // Nobody is asked before such a call, so only what needs no asking is made: not a tool
    // the server does not mark read-only, nor any tool of a server that is not a pack's.
    let refused = narsil.request(json!({"op": "mcp_call", "server": "acme-inv", "tool": "wipe", "input": {}})).unwrap_err();
    assert!(refused.contains("read-only"), "{refused}");
    let refused = narsil.request(json!({"op": "mcp_call", "server": "other", "tool": "anything", "input": {}})).unwrap_err();
    assert!(refused.contains("not a pack's server"), "{refused}");
    assert!(!std::fs::read_to_string(clone.join("asked.log")).unwrap().contains("wipe"), "and the server never heard of it");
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

    // A server of config.toml's own with the name of the pack's does not take its place: the
    // pack is not used while it is there.
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "add", "acme-inv", "--no-check", "--", "/bin/cat"]);
    assert!(!fine, "the name is the pack's: {said}");
    let config_file = narsil.home().join("config/config.toml");
    let config = std::fs::read_to_string(&config_file).unwrap();
    std::fs::write(&config_file, format!("{config}\n[mcp.servers.acme-inv]\ncommand = \"/bin/cat\"\n")).unwrap();
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains("not in use") && listed.contains("one of config.toml's own"), "{listed}");
    narsil.request(json!({"op": "reload"})).unwrap();
    let servers = narsil.ok(&cwd, &["mcp", "list"]);
    assert!(servers.lines().any(|l| l.starts_with("acme-inv")) && !servers.contains("from the acme pack"), "{servers}");
    std::fs::write(&config_file, config).unwrap();
    narsil.request(json!({"op": "reload"})).unwrap();
    assert!(narsil.ok(&cwd, &["pack", "list"]).contains("acme  on"));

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

/// A pack with no server of its own to run: a command, and a build that copies `version` to
/// `built`, so what was last built can be read back.
fn make_small_pack(base: &Path, name: &str, command: &str) -> std::path::PathBuf {
    let src = base.join(format!("{name}-pack"));
    std::fs::create_dir_all(&src).unwrap();
    let manifest = format!(
        "name = \"{name}\"\n[build]\ncommand = [\"sh\", \"build.sh\"]\n[mcp.servers.inv]\ncommand = \"/bin/cat\"\n[[commands]]\nname = \"{command}\"\ntool = \"t\"\n"
    );
    std::fs::write(src.join("pack.toml"), manifest).unwrap();
    std::fs::write(src.join("build.sh"), "cp version built\n").unwrap();
    std::fs::write(src.join("version"), "one\n").unwrap();
    std::fs::write(src.join(".gitignore"), "built\n").unwrap();
    git(&src, &["init", "--quiet", "-b", "main"]);
    git(&src, &["add", "."]);
    git(&src, &["commit", "--quiet", "-m", "first"]);
    src
}

#[test]
fn what_goes_wrong_with_a_pack_leaves_the_others_and_what_was_trusted_as_they_were() {
    let narsil = Narsil::new();
    let cwd = narsil.dir("work");
    let base = narsil.home().parent().unwrap().to_path_buf();
    let packs = narsil.home().join("data/packs");
    let registry = narsil.home().join("config/packs.toml");
    let on = |name: &str, rev: &str| format!("{name}  on  {}", &rev[..10]);

    let acme = make_small_pack(&base, "acme", "/sites");
    narsil.ok(&cwd, &["pack", "add", &acme.to_string_lossy(), "--yes"]);
    let first = git(&acme, &["rev-parse", "HEAD"]);
    assert_eq!(std::fs::read_to_string(packs.join("acme/built")).unwrap(), "one\n");

    // An update nobody could be asked about leaves the pack in use, at what was trusted.
    std::fs::write(acme.join("version"), "two\n").unwrap();
    git(&acme, &["commit", "--quiet", "-am", "two"]);
    let (fine, said) = narsil.try_run(&cwd, &["pack", "update", "acme"]);
    assert!(!fine && said.contains("pass --yes") && said.contains("left at"), "{said}");
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains(&on("acme", &first)) && !listed.contains("not in use"), "{listed}");

    // A build that fails on update leaves what the trusted commit built, built again from it.
    std::fs::write(acme.join("build.sh"), "cp version built\nexit 1\n").unwrap();
    git(&acme, &["commit", "--quiet", "-am", "a build that fails"]);
    let (fine, said) = narsil.try_run(&cwd, &["pack", "update", "acme", "--yes"]);
    assert!(!fine && said.contains("build failed") && said.contains("not updated: acme"), "{said}");
    assert!(narsil.ok(&cwd, &["pack", "list"]).contains(&on("acme", &first)));
    assert_eq!(std::fs::read_to_string(packs.join("acme/built")).unwrap(), "one\n", "not what the failed build left");

    // A packs.toml that cannot be read is not written over, and with it the packs it names.
    let good = std::fs::read_to_string(&registry).unwrap();
    let beta = make_small_pack(&base, "beta", "/racks");
    std::fs::write(&registry, format!("{good}\nrev = oops\n")).unwrap();
    for args in [&["pack", "add", &beta.to_string_lossy(), "--yes"][..], &["pack", "remove", "acme"], &["pack", "disable", "acme"], &["pack", "update", "--yes"]] {
        let (fine, said) = narsil.try_run(&cwd, args);
        assert!(!fine && said.contains("mend it"), "{args:?}: {said}");
    }
    assert_eq!(std::fs::read_to_string(&registry).unwrap(), format!("{good}\nrev = oops\n"));
    assert!(!packs.join("beta").exists());
    std::fs::write(&registry, &good).unwrap();

    // What an add that was cut short left behind does not stand in the way of adding it.
    std::fs::create_dir_all(packs.join("beta")).unwrap();
    std::fs::write(packs.join("beta/half"), "an add that never finished").unwrap();
    narsil.ok(&cwd, &["pack", "add", &beta.to_string_lossy(), "--yes"]);
    assert!(!packs.join("beta/half").exists() && packs.join("beta/built").exists());

    // A pack whose build fails as it is added is not kept, and can be added once mended.
    let gamma = make_small_pack(&base, "gamma", "/pools");
    std::fs::write(gamma.join("build.sh"), "exit 1\n").unwrap();
    git(&gamma, &["commit", "--quiet", "-am", "a build that fails"]);
    let (fine, said) = narsil.try_run(&cwd, &["pack", "add", &gamma.to_string_lossy(), "--yes"]);
    assert!(!fine && said.contains("build failed"), "{said}");
    assert!(!packs.join("gamma").exists());

    // Two packs may not bring the same command: the second is refused before it is trusted.
    let delta = make_small_pack(&base, "delta", "/sites");
    let (fine, said) = narsil.try_run(&cwd, &["pack", "add", &delta.to_string_lossy(), "--yes"]);
    assert!(!fine && said.contains("/sites is also the acme pack's"), "{said}");
    assert!(!packs.join("delta").exists());

    // One pack that cannot be updated does not hold up the ones after it.
    std::fs::write(beta.join("version"), "two\n").unwrap();
    git(&beta, &["commit", "--quiet", "-am", "two"]);
    let second = git(&beta, &["rev-parse", "HEAD"]);
    let (fine, said) = narsil.try_run(&cwd, &["pack", "update", "--yes"]);
    assert!(!fine && said.contains("not updated: acme"), "{said}");
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains(&on("acme", &first)) && listed.contains(&on("beta", &second)), "{listed}");
    assert_eq!(std::fs::read_to_string(packs.join("beta/built")).unwrap(), "two\n");

    // Nothing an update looked at is left beside the clones.
    let left: Vec<String> = std::fs::read_dir(&packs).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with('.')).collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(git(&packs.join("acme"), &["worktree", "list"]).lines().count(), 1);
}

#[test]
fn a_pack_added_at_a_tag_stays_at_it() {
    let narsil = Narsil::new();
    let cwd = narsil.dir("work");
    let base = narsil.home().parent().unwrap().to_path_buf();
    let on = |name: &str, rev: &str| format!("{name}  on  {}", &rev[..10]);

    let acme = make_small_pack(&base, "acme", "/sites");
    let first = git(&acme, &["rev-parse", "HEAD"]);
    git(&acme, &["tag", "v1"]);
    std::fs::write(acme.join("version"), "two\n").unwrap();
    git(&acme, &["commit", "--quiet", "-am", "two"]);
    let second = git(&acme, &["rev-parse", "HEAD"]);
    git(&acme, &["tag", "v2"]);
    std::fs::write(acme.join("version"), "three\n").unwrap();
    git(&acme, &["commit", "--quiet", "-am", "three"]);

    narsil.ok(&cwd, &["pack", "add", &acme.to_string_lossy(), "--rev", "v1", "--yes"]);
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains(&on("acme", &first)) && listed.contains("(follows v1)"), "{listed}");

    // Updating every pack does not move it off the tag it was added at.
    assert!(narsil.ok(&cwd, &["pack", "update", "--yes"]).contains("up to date"));
    assert!(narsil.ok(&cwd, &["pack", "list"]).contains(&on("acme", &first)));

    // A branch or tag is asked for of one pack, and is what it goes by from then on.
    let (fine, said) = narsil.try_run(&cwd, &["pack", "update", "--rev", "v2", "--yes"]);
    assert!(!fine && said.contains("--rev is for one pack"), "{said}");
    narsil.ok(&cwd, &["pack", "update", "acme", "--rev", "v2", "--yes"]);
    let listed = narsil.ok(&cwd, &["pack", "list"]);
    assert!(listed.contains(&on("acme", &second)) && listed.contains("(follows v2)"), "{listed}");
    assert!(narsil.ok(&cwd, &["pack", "update", "--yes"]).contains("up to date"));
}
