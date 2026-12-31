#!/usr/bin/env python3
"""Remake the pictures of the desktop application in docs/img (desktop*.png).

The scripted session of make.sh is played once with `narsil run`, in a home of
its own with a small Obsidian vault beside it. The window is then opened on
that session and driven through WebKitGTK's WebDriver: each picture is what
the web view drew, taken by the driver. No model is called.

Needs a Linux desktop build of narsil, WebKitWebDriver (it comes with
WebKitGTK), git, and a display to open the window on:

    cargo build --features desktop && xvfb-run -s "-screen 0 1400x900x24" docs/screenshots/desktop.py
"""
import base64, json, os, pathlib, shutil, subprocess, sys, time, urllib.request

HERE = pathlib.Path(__file__).resolve().parent
REPO = HERE.parent.parent
BIN = os.environ.get("NARSIL_BIN", str(REPO / "target/debug/narsil"))
OUT = REPO / "docs/img"
DEMO = pathlib.Path("/tmp/narsil-desktop-demo")
PORT = 4466
ELEMENT = "element-6066-11e4-a52e-4f735466cecf"

NOTES = {
    "Tideline/Feed outages.md": """---
tags: [tideline, ops]
status: open
---
# Feed outages

The harbour board's feed drops connections when it is busy, mostly around **high water**.

- 12 Dec: forty minutes of refused connections.
- 19 Dec: the same, shorter.

See [[Retry design]] for what the client does about it, and [[Harbour board|the people who run it]].

```sh
curl -sS https://feed.example.org/tides/whitby | jq '.tides | length'
```
""",
    "Tideline/Retry design.md": """# Retry design

Try three times, waiting half a second and then a second. Give up with the feed's own error.

| attempt | wait before it |
|---------|----------------|
| 1       | none           |
| 2       | 0.5 s          |
| 3       | 1 s            |

Why not more: the command line is used by people standing on a quay. See [[Feed outages]].
""",
    "People/Harbour board.md": "# Harbour board\n\nThey publish the feed. Write to the harbour office; they answer within a week.\n",
    "Journal/2026-12-30.md": "# 30 December\n\nWalked the pier. The backoff idea for tideline came on the way back.\n",
    "Journal/2026-12-31.md": "# 31 December\n\nLast tide table of the year printed.\n",
    "Reading list.md": "# Reading list\n\n- The Riddle of the Sands\n- Tide tables, 1911 edition\n",
}


def seed(env, play=True, wait="2"):
    """A home with one session in it (a plan, two subagents, an MCP server's tools) and a vault.
    Without `play` the session is left to be had in the window, its subagents taking `wait` seconds."""
    subprocess.run([BIN, "stop"], env=env, capture_output=True)
    shutil.rmtree(DEMO, ignore_errors=True)
    project = DEMO / "home/tideline"
    shutil.copytree(HERE / "tideline", project)
    git = ["git", "-C", str(project), "-c", "user.name=demo", "-c", "user.email=demo@example.org"]
    subprocess.run(git + ["init", "-q", "-b", "main"], check=True)
    subprocess.run(git + ["add", "-A"], check=True)
    subprocess.run(git + ["commit", "-q", "-m", "tideline 0.3.0"], check=True)
    for name, text in NOTES.items():
        note = DEMO / "vault" / name
        note.parent.mkdir(parents=True, exist_ok=True)
        note.write_text(text)
    # The subagents take two seconds over their slow step: there is nobody to watch them at it.
    subprocess.run([sys.executable, str(HERE / "script.py"), str(DEMO / "script.txt"), wait], check=True, capture_output=True)
    subprocess.run([BIN, "setup", "--yes", "--provider", "mock", "--name", "demo", "--model", "scripted"], env=env, check=True, capture_output=True)
    config = DEMO / "nh/config/config.toml"
    lines, table = [], ""
    for line in config.read_text().splitlines():
        if line.startswith("["):
            table = line.strip()
        if table == "[permissions]" and line.startswith("mode = "):
            line = 'mode = "auto"'
        if table == "[llmfit]" and line.startswith("command = "):
            line = 'command = ""'
        if table == "[obsidian]" and line.startswith("vault = "):
            line = f'vault = "{DEMO / "vault"}"'
        lines.append(line)
    config.write_text("\n".join(lines) + "\n")
    shutil.copy(HERE / "tracker-mcp.sh", DEMO / "tracker-mcp.sh")
    subprocess.run([BIN, "mcp", "add", "tracker", "--", str(DEMO / "tracker-mcp.sh")], env=env, check=True, capture_output=True)
    if not play:
        return project, None
    said = subprocess.run([BIN, "run", "add retry with backoff to the client, and cover it with tests"], env=env, cwd=project, check=True, capture_output=True, text=True)
    # `narsil run` ends by naming the session it made, among the steps it writes beside the answer.
    return project, (said.stdout + said.stderr).rsplit("(session ", 1)[1].split(")")[0]


class Window:
    """The window, opened by WebKitWebDriver so that its page can be driven and pictured."""

    def __init__(self, env, cwd, session):
        self.driver = subprocess.Popen(["WebKitWebDriver", f"--port={PORT}"], env=env, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(1)
        options = {"binary": BIN, "args": ["ui", "-s", session]}
        self.session = self.ask("POST", "/session", {"capabilities": {"alwaysMatch": {"webkitgtk:browserOptions": options}}}, bare=True)["sessionId"]

    def ask(self, method, path, body=None, bare=False):
        url = f"http://127.0.0.1:{PORT}" + (path if bare else f"/session/{self.session}{path}")
        data = json.dumps(body).encode() if body is not None else None
        request = urllib.request.Request(url, data=data, method=method, headers={"Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=60) as reply:
            return json.loads(reply.read())["value"]

    def js(self, script, *args):
        return self.ask("POST", "/execute/sync", {"script": script, "args": list(args)})

    def type(self, css, text):
        found = self.ask("POST", "/element", {"using": "css selector", "value": css})[ELEMENT]
        self.ask("POST", f"/element/{found}/click", {})
        self.ask("POST", f"/element/{found}/value", {"text": text})

    def picture(self, name, wait=0.8):
        time.sleep(wait)
        (OUT / f"{name}.png").write_bytes(base64.b64decode(self.ask("GET", "/screenshot")))
        print(f"  {name}.png")

    def close(self):
        try:
            self.ask("DELETE", "")
        except Exception:
            pass
        self.driver.terminate()


def main():
    if not os.environ.get("DISPLAY"):
        sys.exit("there is no display to open the window on: run this under xvfb-run")
    env = dict(
        os.environ,
        HOME=str(DEMO / "home"),
        NARSIL_HOME=str(DEMO / "nh"),
        NARSIL_RUNTIME_DIR=os.environ.get("XDG_RUNTIME_DIR", "/tmp") + "/narsil-desktop-demo",
        NARSIL_MOCK_SCRIPT=str(DEMO / "script.txt"),
        # The window is to say nothing to the desktop it is pictured on, and to be drawn on the display given.
        NARSIL_UI_QUIET="1",
        TAURI_WEBVIEW_AUTOMATION="true",
        GDK_BACKEND="x11",
        WEBKIT_DISABLE_DMABUF_RENDERER="1",
    )
    env.pop("WAYLAND_DISPLAY", None)
    project, session = seed(env)
    window = Window(env, project, session)
    close = 'document.getElementById("sheet-close").click()'
    try:
        time.sleep(3)
        window.js('if (document.getElementById("panel").hidden) togglePanel()')
        time.sleep(1.2)
        window.js('const talk = document.getElementById("talk"); talk.scrollTop = talk.scrollHeight')
        window.picture("desktop")
        window.type("#input", "/")
        window.picture("desktop-super", 1.0)
        window.js('setInput(""); closeBar()')
        window.js('run("/trace")')
        time.sleep(1.5)
        window.js('[...document.querySelectorAll(".tr-row.step")].find((row) => /get_issue/.test(row.textContent)).click()')
        time.sleep(0.8)
        window.js('document.querySelector(".tr-row.on").scrollIntoView({ block: "center" })')
        window.picture("desktop-trace")
        window.js(close)
        window.js('run("/stats")')
        window.picture("desktop-stats", 1.4)
        window.js(close)
        window.js('run("//note " + arguments[0])', str(DEMO / "vault/Tideline/Feed outages.md"))
        window.picture("desktop-note", 1.4)
    finally:
        window.close()
        subprocess.run([BIN, "stop"], env=env, capture_output=True)


if __name__ == "__main__":
    main()
