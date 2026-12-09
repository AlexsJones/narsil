//! Working on another machine over SSH, checked with a stand-in for `ssh`: a
//! script that takes what narsil would hand the real one and runs the command
//! in a directory of its own, as a host with that directory for a home would.
//! What is checked is narsil's side of it: what is sent, where the session's
//! work is filed, and what the agent and the user are told.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{Narsil, script};
use serde_json::json;

/// A narsil whose `ssh` is the stand-in. The host `away` cannot be reached;
/// every other name is a machine whose home is `far_home`.
fn narsil() -> Narsil {
    Narsil::with(|base, config| {
        let far = base.join("far");
        std::fs::create_dir_all(far.join("home")).unwrap();
        let shim = far.join("ssh");
        std::fs::write(
            &shim,
            "#!/bin/sh\n\
             # Options first, as narsil gives them, then the host, then one command for its shell.\n\
             while [ $# -gt 0 ]; do case \"$1\" in -o|-l|-p|-i) shift 2;; -T) shift;; *) break;; esac; done\n\
             host=$1; shift\n\
             here=$(cd \"$(dirname \"$0\")\" && pwd -P)\n\
             echo \"$host\" >> \"$here/reached\"\n\
             if [ \"$host\" = away ]; then echo 'ssh: connect to host away port 22: Connection refused' >&2; exit 255; fi\n\
             HOME=\"$here/home\"; export HOME\n\
             cd \"$HOME\" && exec sh -c \"$1\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        config.set("ssh", "program", &format!("{:?}", shim.display().to_string()));
    })
}

fn far_home(narsil: &Narsil) -> PathBuf {
    std::fs::canonicalize(narsil.home().parent().unwrap().join("far/home")).unwrap()
}

fn reached(narsil: &Narsil) -> Vec<String> {
    let log = narsil.home().parent().unwrap().join("far/reached");
    std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect()
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn a_session_on_a_host_does_its_work_there() {
    let narsil = narsil();
    let here = narsil.dir("here");
    let far = far_home(&narsil);
    std::fs::create_dir_all(far.join("app/src")).unwrap();
    std::fs::write(far.join("app/src/main.rs"), "fn main() {\n    println!(\"hi\");\n}\n").unwrap();
    std::fs::write(far.join("app/AGENTS.md"), "Use just, not make.\n").unwrap();
    let app = far.join("app").display().to_string();

    let said = narsil.ok(
        &here,
        &[
            "run",
            "--auto",
            "--ssh",
            &format!("devbox:{app}"),
            &script(&[
                "!bash pwd; echo \"home is $HOME\"",
                r#"!tool read_file {"path":"src/main.rs"}"#,
                r#"!tool write_file {"path":"notes/a b.txt","content":"one\ntwo's\n"}"#,
                r#"!tool edit_file {"path":"notes/a b.txt","old_string":"one","new_string":"ONE"}"#,
                r#"!tool list_dir {}"#,
                r#"!tool glob {"pattern":"**/*.rs"}"#,
                r#"!tool grep {"pattern":"print.n"}"#,
                r#"!tool write_file {"path":"~/in-its-home.txt","content":"x"}"#,
                r#"!tool memory_save {"title":"Devbox builds with just","body":"Not make.","scope":"project"}"#,
                r#"!tool work_plan {"directory":".","root":"Ship the app","items":[{"title":"Build it"}]}"#,
                r#"!tool change_directory {"path":"src"}"#,
                "!bash pwd",
                "!say done",
            ]),
        ],
    );
    let id = said.lines().rev().find_map(|l| l.trim().strip_prefix("(session ").and_then(|r| r.strip_suffix(')'))).expect("a session id").to_string();
    let calls: Vec<(String, String, bool)> = {
        let db = narsil.db();
        let mut stmt = db.prepare("SELECT name, COALESCE(result, ''), is_error FROM tool_calls WHERE session_id = ?1 ORDER BY message_id, seq").unwrap();
        stmt.query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))).unwrap().map(Result::unwrap).collect()
    };
    for (name, result, failed) in &calls {
        assert!(!failed, "{name} failed: {result}");
    }
    let result = |n: usize| calls[n].1.as_str();

    // The shell ran in the directory on the host, with the host's home for its own.
    assert_eq!(result(0), format!("{app}\nhome is {}", far.display()));
    assert_eq!(result(1), "     1\tfn main() {\n     2\t    println!(\"hi\");\n     3\t}\n");
    // The file tools wrote there, and nowhere on this side.
    assert_eq!(result(2), format!("Created {app}/notes/a b.txt (2 lines, 10 bytes)"));
    assert_eq!(read(&far.join("app/notes/a b.txt")), "ONE\ntwo's\n");
    assert!(std::fs::read_dir(&here).unwrap().next().is_none(), "nothing was made in the directory narsil was started from");
    assert!(result(4).starts_with(&format!("{app} (3 entries)\n  notes/\n  src/\n  AGENTS.md  (20 bytes)")), "{}", result(4));
    assert_eq!(result(5).trim(), format!("{app}/src/main.rs"));
    assert!(result(6).contains("src/main.rs:2:") && result(6).contains("println!"), "{}", result(6));
    assert_eq!(read(&far.join("in-its-home.txt")), "x", "~ is the home on the host");
    assert_eq!(result(11), format!("{app}/src"), "a change of directory is a change on the host");

    // The session is where it is: on the host, and its memory and its plan are filed under that place.
    assert_eq!(narsil.text("SELECT cwd FROM sessions WHERE id = ?1", &[&id]), format!("devbox:{app}/src"));
    assert_eq!(narsil.text("SELECT scope FROM memories WHERE title = 'Devbox builds with just'", &[]), format!("project:devbox:{app}"));
    assert_eq!(narsil.text("SELECT project FROM work_items WHERE title = 'Build it'", &[]), format!("devbox:{app}"));
    assert!(reached(&narsil).iter().all(|h| h == "devbox") && reached(&narsil).len() >= 10, "{:?}", reached(&narsil));

    // The agent was told where it is, and given the instructions the project has there.
    let prompt = narsil.text("SELECT system_prompt FROM sessions WHERE id = ?1", &[&id]);
    assert!(prompt.contains(&format!("- Working directory: {app}/src on the host devbox")), "{prompt}");
    assert!(prompt.contains("narsil is not installed on devbox"), "{prompt}");
    assert!(prompt.contains(&format!("# Project instructions ({app}/AGENTS.md on devbox)\nUse just, not make.")), "{prompt}");

    // A later session in the same place on the same host finds what the first left.
    let again = narsil.ok(&here, &["run", "--auto", "--ssh", &format!("devbox:{app}"), "!tool work_next {} ;; !say ok"]);
    assert!(again.contains("ok"), "{again}");
    let next = narsil.text("SELECT result FROM tool_calls WHERE name = 'work_next' ORDER BY rowid DESC LIMIT 1", &[]);
    assert!(next.contains("Build it"), "{next}");
    let second = narsil.text("SELECT system_prompt FROM sessions ORDER BY created_at DESC, rowid DESC LIMIT 1", &[]);
    assert!(second.contains("Devbox builds with just"), "the project's memory is recalled on the host it belongs to");
}

#[test]
fn a_command_that_runs_too_long_is_stopped_on_the_host() {
    let narsil = narsil();
    let far = far_home(&narsil);
    let session = narsil.ok(
        &narsil.dir("here"),
        &[
            "run",
            "--auto",
            "--ssh",
            "devbox",
            &script(&[r#"!tool bash {"command":"echo begun; sleep 3; touch finished-anyway","timeout_secs":1}"#, "!bash exit 3", "!bash echo out; echo err >&2", "!say ok"]),
        ],
    );
    assert!(session.contains("ok"), "{session}");
    let results = narsil.column("SELECT COALESCE(result, '') FROM tool_calls WHERE name = 'bash' ORDER BY message_id, seq", &[]);
    assert!(results[0].starts_with("begun") && results[0].contains("timed out after 1s"), "{}", results[0]);
    assert!(results[1].starts_with("[exit code 3]"), "{}", results[1]);
    assert_eq!(results[2], "out\n[stderr]\nerr");
    // Killing ssh on this side would have left the command running over there.
    std::thread::sleep(Duration::from_secs(4));
    assert!(!far.join("finished-anyway").exists(), "the command went on running on the host after it was stopped");
}

#[test]
fn a_host_that_is_away_is_said_plainly_and_only_the_user_changes_machine() {
    let narsil = narsil();
    let here = narsil.dir("here");
    let (fine, said) = narsil.try_run(&here, &["run", "--auto", "--ssh", "away", "!say hello"]);
    assert!(!fine && said.contains("could not reach away over ssh") && said.contains("Connection refused"), "{said}");
    let (fine, said) = narsil.try_run(&here, &["ssh", "test", "devbox:/no/such/dir"]);
    assert!(!fine && said.contains("on devbox:") && said.contains("/no/such/dir"), "{said}");
    let (fine, said) = narsil.try_run(&here, &["run", "--ssh=-oProxyCommand=evil", "!say hello"]);
    assert!(!fine && said.contains("not a host name narsil can use"), "{said}");

    // The agent cannot take a session to another machine, from here or from a host.
    let local = narsil.ask(&here, r#"!tool change_directory {"path":"devbox:/"} ;; !tool read_file {"path":"devbox:/etc/hostname"} ;; !say ok"#);
    let moved = &local.calls_to("change_directory")[0];
    assert!(moved.failed && moved.result.contains("only the user moves a session between machines"), "{}", moved.result);
    assert!(local.calls_to("read_file")[0].failed);
    assert_eq!(local.cwd(), here.display().to_string());
    let said = narsil.ok(&here, &["run", "--auto", "--ssh", "devbox", r#"!tool change_directory {"path":"other:/"} ;; !tool read_file {"path":"other:/etc/hostname"} ;; !say ok"#]);
    assert!(said.contains("ok"), "{said}");
    let refused = narsil.column("SELECT COALESCE(result, '') FROM tool_calls WHERE is_error = 1 ORDER BY rowid DESC LIMIT 2", &[]);
    assert!(refused.iter().any(|r| r.contains("only the user moves")) && refused.iter().any(|r| r.contains("this session works on devbox")), "{refused:?}");
    assert!(!reached(&narsil).contains(&"other".to_string()), "the other machine was never asked");
}

#[test]
fn the_user_moves_a_session_to_a_host_and_back() {
    let narsil = narsil();
    let here = narsil.dir("here");
    let far = far_home(&narsil);
    std::fs::create_dir_all(far.join("srv")).unwrap();
    let session = narsil.ask(&here, "!bash echo local > made-here.txt ;; !say ok");

    // What /ssh does: ask the daemon to reach the host, then move the session to the place it found.
    let found = narsil.request(json!({ "op": "ssh_open", "host": "devbox", "dir": "~/srv" })).unwrap();
    let place = found["place"].as_str().unwrap().to_string();
    assert_eq!(place, format!("devbox:{}/srv", far.display()));
    assert!(found["says"].as_str().unwrap().contains('@'), "{found}");
    narsil.request(json!({ "op": "set_place", "session": session.id, "place": place })).unwrap();
    assert_eq!(session.cwd(), place);
    let there = narsil.ask_again(&session, &here, "!bash echo remote > made-there.txt ;; !say ok");
    assert!(far.join("srv/made-there.txt").exists() && !here.join("made-there.txt").exists());
    let told = there.everything();
    assert!(told.contains("This session now works on the host devbox, over SSH"), "the move is in the transcript");
    assert!(there.prompt().contains("on the host devbox"), "and the prompt is built again for the new place");

    // And back.
    narsil.request(json!({ "op": "set_place", "session": session.id, "place": here.display().to_string() })).unwrap();
    assert_eq!(session.cwd(), here.display().to_string());
    let back = narsil.ask_again(&session, &here, "!bash echo again > back-here.txt ;; !say ok");
    assert!(here.join("back-here.txt").exists());
    assert!(back.everything().contains("back on the user's own machine"));
    assert!(!back.prompt().contains("on the host devbox"));

    // A place that is not there is refused, and the session stays where it is.
    let refused = narsil.request(json!({ "op": "set_place", "session": session.id, "place": "devbox:/no/such/dir" })).unwrap_err();
    assert!(refused.contains("/no/such/dir"), "{refused}");
    assert_eq!(session.cwd(), here.display().to_string());
}

#[test]
fn a_command_of_the_users_own_runs_where_the_session_is_and_the_agent_is_shown_it() {
    let narsil = narsil();
    let here = narsil.dir("here");
    let far = far_home(&narsil);
    std::fs::write(here.join("local.txt"), "").unwrap();
    std::fs::write(far.join("remote.txt"), "").unwrap();
    let session = narsil.ask(&here, "!say hello");
    let shell = |session: Option<&str>, place: &str, command: &str, id: &str| narsil.request(json!({ "op": "shell", "session": session, "place": place, "command": command, "id": id, "auth_sock": "" })).unwrap();

    // What `! ls` does in the TUI. On this machine it runs here, and the rules that hold the agent back are not the user's.
    let ran = shell(Some(&session.id), "", "ls; echo 'rm -rf /' >/dev/null", "1");
    assert_eq!((ran["output"].as_str().unwrap(), ran["is_error"] == true, ran["noted"] == true), ("local.txt", false, true), "{ran}");
    // With the session on a host, the same thing runs there.
    let place = format!("devbox:{}", far.display());
    narsil.request(json!({ "op": "set_place", "session": session.id, "place": place })).unwrap();
    let ran = shell(Some(&session.id), "", "ls; exit 4", "2");
    assert_eq!((ran["output"].as_str().unwrap(), ran["is_error"] == true), ("remote.txt\n[exit code 4]", true), "{ran}");
    // The agent finds both in front of it when it is next asked something.
    let told = narsil.ask_again(&session, &here, "!say ok").everything();
    assert!(told.contains(&format!("The user ran a command themselves (in {})", here.display())) && told.contains("$ ls; echo 'rm -rf /' >/dev/null"), "{told}");
    assert!(told.contains(&format!("The user ran a command themselves (on the host devbox, in {})", far.display())) && told.contains("remote.txt"), "{told}");

    // With no session it runs in the place given, and there is nobody to show it to.
    let ran = shell(None, &place, "pwd", "3");
    assert_eq!((ran["output"].as_str().unwrap(), ran["noted"] == true), (far.display().to_string().as_str(), false), "{ran}");

    // One that is running is stopped by its name, on the host as well as here.
    std::thread::scope(|s| {
        let going = s.spawn(|| shell(None, &place, "echo begun; sleep 20; touch outlived-it", "4"));
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(narsil.request(json!({ "op": "shell_stop", "id": "4" })).unwrap()["stopped"], true);
        let ended = going.join().unwrap();
        assert!(ended["output"].as_str().unwrap().contains("interrupted before it finished") && ended["is_error"] == true, "{ended}");
    });
    assert_eq!(narsil.request(json!({ "op": "shell_stop", "id": "4" })).unwrap()["stopped"], false);
    assert!(!far.join("outlived-it").exists());
}

#[test]
fn hosts_are_kept_in_the_config_and_a_goal_can_work_on_one() {
    let narsil = narsil();
    let here = narsil.dir("here");
    let far = far_home(&narsil);
    assert!(narsil.ok(&here, &["ssh", "list"]).contains("no hosts yet"));
    // Something to start the daemon, which then has to take up what the command line changes.
    narsil.ask(&here, "!say hello");
    let said = narsil.ok(&here, &["ssh", "add", "devbox", "alex@10.0.0.5:2222", "--dir", "~/work", "-o", "ProxyJump=bastion"]);
    assert!(said.contains("added the host `devbox`"), "{said}");
    assert_eq!(narsil.ok(&here, &["ssh", "list"]).trim(), "devbox  alex@10.0.0.5:2222  ~/work");
    let config = read(&narsil.home().join("config/config.toml"));
    assert!(config.contains("[ssh.hosts.devbox]") && config.contains("options = [\"ProxyJump=bastion\"]"), "{config}");
    let (fine, said) = narsil.try_run(&here, &["ssh", "add", "bad", "host", "--dir", "relative"]);
    assert!(!fine && said.contains("full path"), "{said}");

    // The daemon lists them for /ssh, and keeps what /ssh adds.
    let hosts = narsil.request(json!({ "op": "ssh_save", "name": "build", "host": { "host": "build.example", "dir": "" } })).unwrap();
    let names: Vec<&str> = hosts.as_array().unwrap().iter().map(|h| h["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["build", "devbox"]);
    assert!(narsil.request(json!({ "op": "ssh_save", "name": "bad name", "host": {} })).is_err());
    narsil.request(json!({ "op": "ssh_remove", "name": "build" })).unwrap();
    assert!(!read(&narsil.home().join("config/config.toml")).contains("[ssh.hosts.build]"));

    // A goal started on the host works there, in the directory the config gives it, with nobody watching.
    std::fs::create_dir_all(far.join("work")).unwrap();
    let said = narsil.ok(
        &here,
        &[
            "goal",
            "add",
            "--ssh",
            "devbox",
            &script(&[
                r#"!tool goal_define {"open_ended":false,"done_when":["the file is there"]}"#,
                "!bash echo built > artefact.txt",
                r#"!tool goal_complete {"summary":"Built on the host.","lessons":[]}"#,
                "!say Done.",
            ]),
        ],
    );
    let goal = said.split_whitespace().nth(1).unwrap().to_string();
    narsil.goal_reaches(&goal, &["completed"]);
    assert_eq!(read(&far.join("work/artefact.txt")), "built\n");
    assert_eq!(narsil.text("SELECT cwd FROM goals WHERE id = ?1", &[&goal]), format!("devbox:{}/work", far.display()));

    assert!(narsil.ok(&here, &["ssh", "rm", "devbox"]).contains("removed the host"));
    assert!(narsil.ok(&here, &["ssh", "list"]).contains("no hosts yet"));
}
