#!/usr/bin/env python3
"""Take the pictures of the Mac application in docs/img (mac*.png).

The session is desktop.py's: the scripted one, played once with `narsil run`
in a home of its own. The window is then opened on it and driven by scripts
put in the file NARSIL_UI_DRIVE names (a debug build reads it), and each
picture is of the window itself, as macOS draws it, title bar, shadow and all.
The pack is the demo pack, added through the window as anyone would
(PACK_SOURCE names another place to clone it from). No model is called.

Needs a Mac, a debug build with the window in it, git, Xcode's command line
tools (for `swift`), and leave for the terminal to record the screen (System
Settings, Privacy & Security). The window opens on your screen for half a
minute; it is brought to the front again if you leave it, as a window behind
another is drawn greyed. With Pillow installed the files are made smaller.

    cargo build --features desktop && docs/screenshots/desktop-mac.py
"""
import json, os, pathlib, subprocess, sys, time

sys.dont_write_bytecode = True
from desktop import BIN, DEMO, OUT, seed

PACK = os.environ.get("PACK_SOURCE", "https://github.com/AlexsJones/narsil-demo-pack")
DRIVE = DEMO / "drive.js"
SEEN = DEMO / "seen.jsonl"

# The number macOS knows a program's window by, which `screencapture` takes it by.
FIND = """
import CoreGraphics
let pid = Int(CommandLine.arguments[1])!
let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
for w in all where w["kCGWindowOwnerPID"] as? Int == pid && w["kCGWindowLayer"] as? Int == 0 { print(w["kCGWindowNumber"]!); break }
"""


FRONT = """
import AppKit
NSRunningApplication(processIdentifier: pid_t(CommandLine.arguments[1])!)?.activate(options: [.activateAllWindows])
Thread.sleep(forTimeInterval: 0.3)
print(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0)
"""


def swift(code, *args):
    file = DEMO / "do.swift"
    file.write_text(code)
    return subprocess.run(["swift", str(file), *map(str, args)], capture_output=True, text=True).stdout.strip()


def smaller(file):
    """A window is a few flat colours and the edges of letters: 256 colours hold it."""
    try:
        from PIL import Image
    except ImportError:
        return
    with Image.open(file) as image:
        small = image.convert("RGBA").quantize(256, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.FLOYDSTEINBERG)
    small.save(file, optimize=True)


class Window:
    size = None

    def __init__(self, env, cwd, session=None):
        # Behind the lock screen windows are not drawn, and every picture would be of an empty one.
        if "CGSSessionScreenIsLocked" in subprocess.run(["ioreg", "-n", "Root", "-d1", "-a"], capture_output=True, text=True).stdout:
            sys.exit("the screen is locked: unlock it, and run this again")
        DRIVE.write_text("")
        SEEN.write_text("")
        self.app = subprocess.Popen([BIN, "ui", *(["-s", session] if session else [])], env=env, cwd=cwd)
        for _ in range(20):
            time.sleep(0.5)
            self.id = swift(FIND, self.app.pid)
            if self.id:
                self.front()
                return
        sys.exit("the window did not open")

    def js(self, script, wait=0.8):
        with DRIVE.open("a") as f:
            f.write("{ " + " ".join(script.split("\n")) + " }\n")
        time.sleep(wait)

    def run(self, command, wait=1.0):
        self.js(f"run({json.dumps(command)})", wait)

    def told(self, what, seconds=30):
        """Wait until narsil has told the window something with `what` in it, since last asked."""
        for _ in range(seconds * 5):
            if what in SEEN.read_text():
                SEEN.write_text("")
                time.sleep(0.6)
                return
            time.sleep(0.2)
        raise SystemExit(f"the window was not told of {what!r}")

    def front(self):
        swift(FRONT, self.app.pid)

    def picture(self, name):
        """The window as it stands."""
        file = OUT / f"{name}.png"
        for _ in range(4):
            subprocess.run(["screencapture", "-x", "-l", self.id, str(file)], check=True)
            # The window in front has the larger shadow, and so the larger picture.
            size = file.read_bytes()[16:24]
            Window.size = Window.size or size
            if size == Window.size:
                break
            self.front()
        else:
            raise SystemExit(f"{name}: the window would not stay in front")
        smaller(file)
        print(f"  {name}.png")

    def close(self):
        self.app.terminate()
        self.app.wait()


def home():
    return dict(
        os.environ,
        HOME=str(DEMO / "home"),
        # Where macOS's own libraries look for the home: what the page keeps goes there too,
        # and not in with what your own narsil's window keeps.
        CFFIXED_USER_HOME=str(DEMO / "home"),
        NARSIL_HOME=str(DEMO / "nh"),
        NARSIL_RUNTIME_DIR="/tmp/narsil-desktop-demo-run",
        NARSIL_MOCK_SCRIPT=str(DEMO / "script.txt"),
        NARSIL_UI_QUIET="1",
        NARSIL_UI_DRIVE=str(DRIVE),
        NARSIL_UI_WITNESS=str(SEEN),
    )


def main():
    env = home()
    project, session = seed(env)
    window = Window(env, project, session)
    try:
        window.js('if (document.getElementById("panel").hidden) togglePanel()', 1.5)
        window.js('const talk = document.getElementById("talk"); talk.scrollTop = talk.scrollHeight')
        window.picture("mac")

        window.run("/trace", 1.5)
        window.js('[...document.querySelectorAll(".tr-row.step")].find((row) => /edit_file/.test(row.textContent)).click()')
        window.js('document.querySelector(".tr-row.on").scrollIntoView({ block: "center" })')
        window.picture("mac-trace")

        # A pack, from nothing: where it is typed in, what it will run, and what it then brings.
        window.run("/packs")
        window.js(f'const f = document.querySelector(".block.form form"); f.source.value = {json.dumps(PACK)}; f.oninput(); f.requestSubmit()')
        window.told("//pack answer yes")
        window.picture("mac-pack-trust")
        window.run("//pack answer yes")
        window.told("All packs")
        window.run("/packs")
        window.picture("mac-packs")
        window.run("//pack show demo")
        window.picture("mac-pack")
        window.run("/sites", 2)
        window.picture("mac-pack-sites")
    finally:
        window.close()
        subprocess.run([BIN, "stop"], env=env, capture_output=True)


if __name__ == "__main__":
    main()
