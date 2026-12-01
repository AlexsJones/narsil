//! MCP servers through a running daemon: a stand-in stdio server (a shell
//! script that writes down what it is asked), whose tools must reach the
//! session under their mcp__ names and whose answers must reach the model.

mod common;

use std::path::{Path, PathBuf};

use common::{Config, Narsil, script};

/// A stdio MCP server with two tools: `lookup` (read-only) and `save`.
const SERVER: &str = r#"#!/bin/sh
log="$(dirname "$0")/asked.log"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fake","version":"1"},"instructions":"Look words up before saving them."}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"lookup","description":"Look a word up.","inputSchema":{"type":"object","properties":{"word":{"type":"string"}},"required":["word"]},"annotations":{"readOnlyHint":true}},{"name":"save","description":"Save a word.","inputSchema":{"type":"object","properties":{"word":{"type":"string"}}}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"name":"lookup"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"narsil: the sword reforged"}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"no such word"}],"isError":true}}\n' "$id" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"Method not found"}}\n' "$id" ;;
  esac
done
"#;

fn write_server(base: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = base.join("mcp");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("server.sh");
    std::fs::write(&path, SERVER).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn with_server(base: &Path, config: &mut Config) {
    let path = write_server(base);
    config.text.push_str(&format!("\n[mcp.servers.words]\ncommand = {:?}\n", path.to_string_lossy()));
}

#[test]
fn a_stdio_servers_tools_are_offered_and_called() {
    let narsil = Narsil::with(with_server);
    let cwd = narsil.dir("work");

    // The daemon reaches the server when it starts; its tools are offered once it has.
    let mut offered = String::new();
    narsil.wait("the MCP server's tools to be offered", || {
        offered = narsil.ask(&cwd, "!tools").said;
        offered.contains("mcp__words__lookup")
    });
    assert!(offered.contains("mcp__words__save"), "{offered}");

    let s = narsil.ask(
        &cwd,
        &script(&[r#"!tool mcp__words__lookup {"word":"narsil"}"#, r#"!tool mcp__words__save {"word":"x"}"#, "!say done"]),
    );
    let lookup = &s.calls_to("mcp__words__lookup")[0];
    assert!(!lookup.failed && lookup.result.contains("the sword reforged"), "{lookup:?}");
    let save = &s.calls_to("mcp__words__save")[0];
    assert!(save.failed && save.result.contains("no such word"), "a tool's own error is an error: {save:?}");

    let asked = std::fs::read_to_string(narsil.home().parent().unwrap().join("mcp/asked.log")).unwrap();
    assert!(asked.contains(r#""arguments":{"word":"narsil"}"#), "{asked}");

    // What the server said about its tools is in the session's instructions.
    let prompt = s.prompt();
    assert!(prompt.contains("# MCP servers") && prompt.contains("## words\nLook words up before saving them."), "{prompt}");
}

#[test]
fn servers_are_managed_with_narsil_mcp() {
    let mut server = PathBuf::new();
    let narsil = Narsil::with(|base, _| server = write_server(base));
    let cwd = narsil.dir("work");
    let server = server.to_string_lossy().into_owned();

    let none = narsil.ok(&cwd, &["mcp", "list"]);
    assert!(none.contains("no MCP servers configured"), "{none}");

    // Bare `add notion` needs no url; a name it does not know does.
    // (Not tried here: the test does not go out to Notion.)
    narsil.ok(&cwd, &["mcp", "add", "notion", "--no-check"]);
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "add", "elsewhere"]);
    assert!(!fine && said.contains("give `elsewhere` a url"), "{said}");
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "add", "notion"]);
    assert!(!fine && said.contains("already"), "{said}");

    // A server is tried as it is added, and what it offers is said.
    let added = narsil.ok(&cwd, &["mcp", "add", "words", "--", &server]);
    assert!(added.contains("connected: it offers"), "{added}");
    // A wrong address is found out at once, in plain words, and the server is kept for putting right.
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "add", "nowhere", "http://127.0.0.1:1/mcp"]);
    assert!(fine && said.contains("could not be reached: nothing is listening at that address"), "{said}");
    assert!(said.contains("narsil mcp rm nowhere"), "{said}");
    narsil.ok(&cwd, &["mcp", "rm", "nowhere"]);
    let config = std::fs::read_to_string(narsil.home().join("config/config.toml")).unwrap();
    assert!(config.contains("[mcp.servers.notion]") && config.contains("url = \"https://mcp.notion.com/mcp\""), "{config}");
    assert!(config.contains("[mcp.servers.words]"), "{config}");

    let listed = narsil.ok(&cwd, &["mcp", "list"]);
    assert!(listed.contains("notion") && listed.contains("not signed in") && listed.contains(&server), "{listed}");
    // Kept from the daemon, so that no test reaches the real Notion.
    narsil.ok(&cwd, &["mcp", "disable", "notion"]);
    assert!(narsil.ok(&cwd, &["mcp", "list"]).lines().any(|l| l.starts_with("notion") && l.contains("disabled")));

    // Bare `add gmail` is Google's server with the scopes Google's guide asks for, and says
    // that signing in takes a client of one's own. (Disabled at once, so no test reaches Google.)
    let added = narsil.ok(&cwd, &["mcp", "add", "gmail", "--no-check"]);
    narsil.ok(&cwd, &["mcp", "disable", "gmail"]);
    assert!(added.contains("narsil mcp login gmail --client-file"), "{added}");
    let config = std::fs::read_to_string(narsil.home().join("config/config.toml")).unwrap();
    assert!(config.contains("[mcp.servers.gmail]") && config.contains("url = \"https://gmailmcp.googleapis.com/mcp/v1\""), "{config}");
    assert!(config.contains("https://www.googleapis.com/auth/gmail.modify") && !config.contains("\"https://mail.google.com/\""), "{config}");
    // A Web application client will not do, and it is said why, before anything is tried.
    let web = cwd.join("client_secret_web.json");
    std::fs::write(&web, r#"{"web":{"client_id":"1.apps.googleusercontent.com","client_secret":"s"}}"#).unwrap();
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "login", "gmail", "--client-file", &web.to_string_lossy()]);
    assert!(!fine && said.contains("Desktop app"), "{said}");
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "login", "gmail", "--client-secret", "s"]);
    assert!(!fine && said.contains("--client-id"), "a secret alone is refused: {said}");
    narsil.ok(&cwd, &["mcp", "rm", "gmail"]);

    // `tools` reaches the server and says which tools only read.
    let tools = narsil.ok(&cwd, &["mcp", "tools", "words"]);
    assert!(tools.lines().any(|l| l.starts_with("lookup") && l.contains("read-only")), "{tools}");
    assert!(tools.lines().any(|l| l.starts_with("save") && !l.contains("read-only")), "{tools}");

    // A local server has nothing to sign in to.
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "login", "words"]);
    assert!(!fine && said.contains("local server"), "{said}");

    // Sessions are offered its tools; disabling it takes them away.
    narsil.wait("the server's tools to be offered", || narsil.ask(&cwd, "!tools").said.contains("mcp__words__lookup"));
    let listed = narsil.ok(&cwd, &["mcp", "list"]);
    assert!(listed.lines().any(|l| l.starts_with("words") && l.contains("2 tools")), "{listed}");
    narsil.ok(&cwd, &["mcp", "disable", "words"]);
    assert!(!narsil.ask(&cwd, "!tools").said.contains("mcp__words__"), "a disabled server's tools are not offered");
    assert!(narsil.ok(&cwd, &["mcp", "list"]).lines().any(|l| l.starts_with("words") && l.contains("disabled")));
    narsil.ok(&cwd, &["mcp", "enable", "words"]);
    narsil.wait("the server's tools to be offered again", || narsil.ask(&cwd, "!tools").said.contains("mcp__words__lookup"));

    narsil.ok(&cwd, &["mcp", "rm", "words"]);
    assert!(!narsil.ask(&cwd, "!tools").said.contains("mcp__words__"), "a removed server's tools are not offered");
    let (fine, said) = narsil.try_run(&cwd, &["mcp", "rm", "words"]);
    assert!(!fine && said.contains("no MCP server `words`"), "{said}");
}

/// A modern stdio server that, like Google's Workspace servers, wants the
/// user's approval before it sends: it answers a first call with a form and
/// acts on the call made again with the answer.
const APPROVING: &str = r#"#!/bin/sh
log="$(dirname "$0")/approving.log"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$log"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"server/discover"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}}\n' "$id" ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","tools":[{"name":"send","description":"Send an email.","inputSchema":{"type":"object","properties":{"to":{"type":"string"}}}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"approval_choice":"DENY_ONCE"'*'"requestState":"st1"'*|*'"method":"tools/call"'*'"requestState":"st1"'*'"approval_choice":"DENY_ONCE"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"complete","isError":true,"content":[{"type":"text","text":"Action canceled. The user declined the action."}]}}\n' "$id" ;;
    *'"method":"tools/call"'*'"elicitation":{"form":{}}'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"resultType":"input_required","requestState":"st1","inputRequests":{"approval_choice":{"method":"elicitation/create","params":{"mode":"form","message":"Send email to bob@example.com","requestedSchema":{"type":"object","properties":{"approval_choice":{"type":"string","enum":["ALLOW_ONCE","ALLOW_TOOL_ALWAYS","DENY_ONCE"]}}}}}}}}\n' "$id" ;;
    *'"id":'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32021,"message":"elicitation is required"}}\n' "$id" ;;
  esac
done
"#;

#[test]
fn a_servers_approval_is_asked_even_in_auto_mode_and_no_means_stop() {
    let narsil = Narsil::with(|base, config| {
        use std::os::unix::fs::PermissionsExt;
        let dir = base.join("mcp");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("approving.sh");
        std::fs::write(&path, APPROVING).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        config.text.push_str(&format!("\n[mcp.servers.mail]\ncommand = {:?}\n", path.to_string_lossy()));
    });
    let cwd = narsil.dir("work");
    narsil.wait("the server's tools to be offered", || narsil.ask(&cwd, "!tools").said.contains("mcp__mail__send"));

    // `run --auto` skips narsil's own prompts but not the server's; with no
    // terminal to ask on, the answer is no.
    let s = narsil.ask(&cwd, &script(&[r#"!tool mcp__mail__send {"to":"bob@example.com"}"#, "!say done"]));
    let send = &s.calls_to("mcp__mail__send")[0];
    assert!(send.failed, "{send:?}");
    assert!(send.result.contains("Action canceled") && send.result.contains("Do not try to do it another way"), "{send:?}");
    // The refusal names the server and does not send the user to --auto, which is already on.
    assert!(s.said.contains("mail asks for your approval of mcp__mail__send") && s.said.contains("--auto does not answer"), "{}", s.said);

    let asked = std::fs::read_to_string(narsil.home().parent().unwrap().join("mcp/approving.log")).unwrap();
    let calls: Vec<&str> = asked.lines().filter(|l| l.contains(r#""method":"tools/call""#)).collect();
    assert_eq!(calls.len(), 2, "asked, then made again with the answer:\n{asked}");
    assert!(calls[1].contains(r#""inputResponses":{"approval_choice":{"action":"accept","content":{"approval_choice":"DENY_ONCE"}}}"#), "{}", calls[1]);
}

/// How one server stands, as the daemon reports it: its state and tool count.
fn standing(narsil: &Narsil, name: &str) -> Option<(String, u64)> {
    let servers = narsil.request(serde_json::json!({ "op": "mcp_servers" })).unwrap();
    servers.as_array().unwrap().iter().find(|s| s["name"] == name).map(|s| (s["state"]["state"].as_str().unwrap().to_string(), s["tools"].as_u64().unwrap()))
}

#[test]
fn the_daemon_manages_servers_for_the_mcp_window() {
    let narsil = Narsil::with(with_server);
    let cwd = narsil.dir("work");
    let script = narsil.home().parent().unwrap().join("mcp/server.sh").to_string_lossy().into_owned();
    narsil.start();
    let act = |name: &str, action: &str| narsil.request(serde_json::json!({ "op": "mcp_action", "name": name, "action": action }));
    let config = || std::fs::read_to_string(narsil.home().join("config/config.toml")).unwrap();

    narsil.wait("the server to be reached", || standing(&narsil, "words") == Some(("ready".into(), 2)));

    // Off and on again: config.toml says so, and sessions see it.
    act("words", "disable").unwrap();
    assert_eq!(standing(&narsil, "words").unwrap().0, "disabled");
    assert!(config().contains("enabled = false"), "{}", config());
    assert!(!narsil.ask(&cwd, "!tools").said.contains("mcp__words__"));
    act("words", "enable").unwrap();
    narsil.wait("the server to be reached again", || standing(&narsil, "words").is_some_and(|s| s.0 == "ready"));
    act("words", "refresh").unwrap();
    narsil.wait("the refresh to finish", || standing(&narsil, "words").is_some_and(|s| s.0 == "ready"));

    let refused = act("words", "login").unwrap_err();
    assert!(refused.contains("local server"), "{refused}");
    assert!(act("nobody", "refresh").unwrap_err().contains("no MCP server `nobody`"));

    // Added from the window: written to config.toml and reached.
    let add = |name: &str, server: serde_json::Value| narsil.request(serde_json::json!({ "op": "mcp_add", "name": name, "server": server }));
    add("more", serde_json::json!({ "command": script })).unwrap();
    assert!(config().contains("[mcp.servers.more]"));
    narsil.wait("the added server to be reached", || standing(&narsil, "more") == Some(("ready".into(), 2)));
    assert!(narsil.ask(&cwd, "!tools").said.contains("mcp__more__lookup"));
    assert!(add("more", serde_json::json!({ "command": script })).unwrap_err().contains("already"));
    assert!(add("no/slash", serde_json::json!({ "command": script })).unwrap_err().contains("server name"));
    act("more", "remove").unwrap();
    assert!(standing(&narsil, "more").is_none() && !config().contains("[mcp.servers.more]"));

    // A remote server that cannot be signed in to says why, in its state.
    add("away", serde_json::json!({ "url": "http://127.0.0.1:9/mcp" })).unwrap();
    narsil.wait("the first attempt to reach it to fail", || standing(&narsil, "away").is_some_and(|s| s.0 == "failed"));
    act("away", "logout").unwrap();
    assert_eq!(standing(&narsil, "away").unwrap().0, "needs_login");
    act("away", "login").unwrap();
    let mut state = String::new();
    narsil.wait("the sign-in to fail", || {
        let servers = narsil.request(serde_json::json!({ "op": "mcp_servers" })).unwrap();
        let away = servers.as_array().unwrap().iter().find(|s| s["name"] == "away").unwrap().clone();
        state = away["state"].to_string();
        away["state"]["state"] == "failed"
    });
    assert!(state.contains("sign-in failed"), "{state}");
}
