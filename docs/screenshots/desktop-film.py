#!/usr/bin/env python3
"""Film the Mac application: docs/img/mac-tour.gif, and clips to post elsewhere.

One take of the real window, driven as in desktop-mac.py: a request worked on
live, its trace, a pack added and used, the themes. It is recorded with
ScreenCaptureKit and cut into a clip a scene, each as an MP4 (1920x1080) and a
GIF (1280x720), and the tour of all of them for the README. The pointer is
drawn in the page, as nothing moves the real one. No model is called.

Needs what desktop-mac.py needs, macOS 15, Pillow, and ffmpeg. The clips go to
the directory given, or target/film; --film only films,
and --cut only cuts the film last taken. Leave the window in front while it films.

    cargo build --features desktop && docs/screenshots/desktop-film.py [--film | --cut] [directory]
"""
import importlib, json, pathlib, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor

sys.dont_write_bytecode = True
from PIL import Image, ImageDraw, ImageFilter
from desktop import BIN, DEMO, OUT, REPO, seed

mac = importlib.import_module("desktop-mac")

RECORD = """
import AppKit
import ScreenCaptureKit
final class Told: NSObject, SCRecordingOutputDelegate {
  func recordingOutputDidStartRecording(_ r: SCRecordingOutput) { print("started"); fflush(stdout) }
  func recordingOutputDidFinishRecording(_ r: SCRecordingOutput) { exit(0) }
  func recordingOutput(_ r: SCRecordingOutput, didFailWithError e: Error) { print("failed: \\(e)"); exit(1) }
}
let app = NSApplication.shared  // a program has to be known to the window server to film
let told = Told()
let args = CommandLine.arguments
let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
guard let window = content.windows.first(where: { $0.windowID == UInt32(args[1])! }) else { print("no window"); exit(1) }
// The window as part of its screen, with nothing else on it.
let mid = CGPoint(x: window.frame.midX, y: window.frame.midY)
guard let screen = content.displays.first(where: { $0.frame.contains(mid) }) else { print("no screen"); exit(1) }
let c = SCStreamConfiguration()
c.sourceRect = window.frame.offsetBy(dx: -screen.frame.minX, dy: -screen.frame.minY)
c.width = Int(window.frame.width) * 2; c.height = Int(window.frame.height) * 2
c.minimumFrameInterval = CMTime(value: 1, timescale: 30)
c.showsCursor = false
let stream = SCStream(filter: SCContentFilter(display: screen, including: [window]), configuration: c, delegate: nil)
let rc = SCRecordingOutputConfiguration()
rc.outputURL = URL(fileURLWithPath: args[2])
try stream.addRecordingOutput(SCRecordingOutput(configuration: rc, delegate: told))
try await stream.startCapture()
_ = readLine()
try await stream.stopCapture()
try await Task.sleep(for: .seconds(5))
"""

# A pointer to follow, and hands to type with.
HANDS = """
window.film = (() => {
  const p = document.createElement("div");
  p.style.cssText = "position:fixed;left:0;top:0;z-index:999;pointer-events:none;width:22px;height:22px;transition:transform .55s cubic-bezier(.3,.7,.2,1);transform:translate(620px,560px);filter:drop-shadow(0 1px 2px rgba(0,0,0,.4))";
  p.innerHTML = '<svg viewBox="0 0 22 22" width="22" height="22"><path d="M3 2l14 10.5-6.4.9L7.2 19z" fill="#111" stroke="#fff" stroke-width="1.5" stroke-linejoin="round"/></svg>';
  document.body.appendChild(p);
  const hide = () => (p.style.opacity = 0), show = () => (p.style.opacity = 1);
  const click = (el, act) => {
    show();
    const r = el.getBoundingClientRect();
    p.style.transform = `translate(${r.left + Math.min(r.width / 2, 120)}px,${r.top + r.height / 2}px)`;
    setTimeout(() => {
      p.animate([{ scale: 1 }, { scale: 0.78 }, { scale: 1 }], 180);
      act ? act() : el.click();
    }, 620);
  };
  const type = (el, text, ms) => {
    let i = 0;
    const t = setInterval(() => {
      if (el.id === "input") setInput(text.slice(0, ++i));
      else { el.value = text.slice(0, ++i); el.dispatchEvent(new Event("input", { bubbles: true })); }
      if (i >= text.length) clearInterval(t);
    }, ms);
  };
  return { click, type, hide, show };
})()
"""


def record(window, file):
    """Film the window until the function it gives is called."""
    code = DEMO / "record.swift"
    code.write_text(RECORD)
    tool = DEMO / "record"
    subprocess.run(["swiftc", "-suppress-warnings", str(code), "-o", str(tool)], check=True)
    window.front()
    film = subprocess.Popen([str(tool), window.id, str(file)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    if film.stdout.readline().strip() != "started":
        raise SystemExit("the window could not be filmed")
    began = time.time()

    def stop():
        film.stdin.write("\n")
        film.stdin.close()
        film.wait(30)

    return began, stop


def act(window, began):
    """The scenes, and when each began and ended in the film."""
    cuts = {}
    at = lambda: time.time() - began
    js = window.js

    start = at()
    js('film.hide(); film.type(document.getElementById("input"), "add retry with backoff to the client, and cover it with tests", 26)', 2.1)
    js("send()", 0.5)
    js('if (document.getElementById("panel").hidden) togglePanel()', 0)
    time.sleep(8)
    cuts["run"] = (start, at())

    start = at()
    js("film.show(); summon()", 0.7)
    js('film.type(document.getElementById("input"), "/trace", 70)', 0.9)
    js('closeBar(); run("/trace")', 1.3)
    for tool, wait in (("get_issue", 1.7), ("edit_file", 1.9), ("spawn_agents", 1.7)):
        js(f'const row = [...document.querySelectorAll(".tr-row.step")].find((r) => /{tool}/.test(r.textContent)); row.scrollIntoView({{ block: "center", behavior: "smooth" }}); setTimeout(() => film.click(row), 350)', wait + 0.35)
    cuts["trace"] = (start, at())
    js("shut(); film.hide()", 0.5)

    start = at()
    js('film.show(); run("/packs")', 1.0)
    js(f'film.click(document.querySelector(".block.form input"), () => film.type(document.querySelector(".block.form input"), {json.dumps(mac.PACK)}, 16))', 1.9)
    mac.SEEN.write_text("")
    js('film.click(document.querySelector(".block.form button"))', 0.7)
    window.told("//pack answer yes")
    time.sleep(1.4)
    js('film.click(document.querySelector(".block.question .yes"))', 0.7)
    window.told("All packs")
    js('film.click([...document.querySelectorAll("#sheet-body .acts button")].at(-1))', 1.6)
    js('film.click(document.querySelector("#sheet-body .item.can"))', 1.9)
    js('film.click(document.querySelector("#sheet-body .item.can"))', 2.2)
    js('film.click(document.querySelector("#sheet-body tr.can"))', 2.4)
    cuts["packs"] = (start, at())
    js("shut(); film.hide()", 0.5)

    start = at()
    js("summon()", 0.9)
    js('setInput("/theme ")', 0.9)
    for theme in ("dracula", "nord", "tokyo-night", "catppuccin", "gruvbox"):
        js(f'light(bar.picks.findIndex((p) => p.theme === "{theme}"))', 0.75)
    js("takePick()", 1.6)
    cuts["themes"] = (start, at())
    return cuts


def stage(size, room):
    """What a film `size` stands on, and the shape cut from it: a dusk of colour, the
    window's shadow, and its round corners, with `room` pixels clear above and below."""
    w, h = size
    wide, high = window_size
    ih = h - 2 * room
    iw = round(ih * wide / high)
    if iw > w - 2 * room:
        iw = w - 2 * room
        ih = round(iw * high / wide)
    iw, ih = iw // 2 * 2, ih // 2 * 2
    x, y = (w - iw) // 2, (h - ih) // 2
    small = Image.new("RGB", (2, 2))
    small.putdata([(43, 32, 74), (96, 52, 84), (30, 40, 78), (222, 120, 62)])
    ground = small.resize((w, h), Image.Resampling.BICUBIC)
    radius = round(54 * iw / wide)

    def shape(at, canvas, scale=4):
        m = Image.new("L", (canvas[0] * scale, canvas[1] * scale), 0)
        ImageDraw.Draw(m).rounded_rectangle([at[0] * scale, at[1] * scale, (at[0] + iw) * scale - 1, (at[1] + ih) * scale - 1], radius * scale, fill=255)
        return m.resize(canvas, Image.Resampling.LANCZOS)

    shadow = shape((x, y + h // 70), (w, h)).filter(ImageFilter.GaussianBlur(h // 45)).point(lambda a: a * 55 // 100)
    ground.paste((0, 0, 0), (0, 0), shadow)
    name = f"{w}x{h}"
    ground.save(DEMO / f"ground-{name}.png")
    shape((0, 0), (iw, ih)).save(DEMO / f"mask-{name}.png")
    return name, (iw, ih, x, y)


def buttons():
    """The window's three buttons. While a window is filmed macOS draws a "sharing" button over
    them, which nobody using narsil sees: `cut` covers it with the sidebar beside it, and puts
    these back where they were."""
    big = 4
    at = Image.new("RGBA", (160 * big, 64 * big), (0, 0, 0, 0))
    draw = ImageDraw.Draw(at)
    for x, face, edge in ((32, "#ec6765", "#e24b41"), (78, "#f2ca44", "#e1b32c"), (124, "#65c466", "#3fb540")):
        draw.ellipse([(x - 14) * big, 18 * big, (x + 14) * big, 46 * big], fill=face, outline=edge, width=big)
    at.resize((160, 64), Image.Resampling.LANCZOS).save(DEMO / "buttons.png")


def cut(film, spans, size, room, out, gif, speed=1.0, fps=15):
    """The spans of the film, one after another, on their stage."""
    name, (iw, ih, x, y) = stage(size, room)
    parts = "".join(f"[v{i}]trim={a:.2f}:{b:.2f},setpts=(PTS-STARTPTS)/{speed}[p{i}];" for i, (a, b) in enumerate(spans))
    n = len(spans)
    # The still pictures have no end of their own, and a palette is only made at the end.
    seconds = sum(b - a for a, b in spans) / speed
    # The window is only filmed when it changes: made even first, so that a cut falls where it is meant to.
    graph = f"[0:v]fps=30,split[f0][f1];[f1]crop=6:50:150:7,scale=142:50[side];[f0][side]overlay=6:7[f2];[f2][3:v]overlay=0:0:shortest=1,scale={iw}:{ih}:flags=lanczos,split={n}" + "".join(f"[v{i}]" for i in range(n)) + ";" + parts + "".join(f"[p{i}]" for i in range(len(spans))) + f"concat=n={len(spans)}:v=1,fps={fps if gif else 30},format=rgba[w];"
    graph += f"[2:v]format=gray[m];[w][m]alphamerge[c];[1:v][c]overlay={x}:{y}:shortest=1"
    if gif:
        graph += ",split[a][b];[a]palettegen=stats_mode=full:max_colors=256[pal];[b][pal]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle[o]"
        end = ["-loop", "0"]
    else:
        graph += ",format=yuv420p[o]"
        end = ["-c:v", "libx264", "-preset", "medium", "-crf", "16", "-movflags", "+faststart"]
    loop = lambda f: ["-loop", "1", "-framerate", "30", "-t", f"{seconds:.2f}", "-i", str(f)]
    subprocess.run(["ffmpeg", "-y", "-v", "error", "-i", str(film), *loop(DEMO / f"ground-{name}.png"), *loop(DEMO / f"mask-{name}.png"), "-loop", "1", "-framerate", "30", "-i", str(DEMO / "buttons.png"), "-filter_complex", graph, "-map", "[o]", "-t", f"{seconds:.2f}", *end, str(out)], check=True)
    print(f"  {out}  {out.stat().st_size / 1e6:.1f} MB")


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    to = pathlib.Path(args[0]) if args else REPO / "target/film"
    to.mkdir(parents=True, exist_ok=True)
    # Kept with the clips: the demo's own directory is emptied by the next run of any of these scripts.
    film = to / "film.mov"
    if "--cut" in sys.argv:
        return make(film, json.loads((to / "cuts.json").read_text()), to)
    env = mac.home()
    project, _ = seed(env, play=False, wait="3")
    window = mac.Window(env, project)
    try:
        time.sleep(1.5)
        window.js(HANDS, 0.5)
        began, stop = record(window, film)
        time.sleep(0.4)
        cuts = act(window, began)
        time.sleep(0.3)
        stop()
    finally:
        window.close()
        subprocess.run([BIN, "stop"], env=env, capture_output=True)
    (to / "cuts.json").write_text(json.dumps(cuts))
    if "--film" not in sys.argv:
        make(film, cuts, to)


def make(film, cuts, to):
    global window_size
    frame = DEMO / "frame.png"
    subprocess.run(["ffmpeg", "-y", "-v", "error", "-i", str(film), "-frames:v", "1", str(frame)], check=True)
    window_size = Image.open(frame).size
    buttons()
    jobs = [(film, [cuts["run"], cuts["trace"], cuts["packs"], cuts["themes"]], (1380, 942), 34, OUT / "mac-tour.gif", True, 1.6, 10)]
    for name, span in [*((n, [s]) for n, s in cuts.items()), ("tour", list(cuts.values()))]:
        jobs.append((film, span, (1920, 1080), 60, to / f"narsil-{name}.mp4", False, 1.15))
        if name != "tour":
            jobs.append((film, span, (1280, 720), 36, to / f"narsil-{name}.gif", True, 1.15, 15))
    # Two at a time: each has the machine's cores to itself already.
    with ThreadPoolExecutor(2) as pool:
        list(pool.map(lambda job: cut(*job), jobs))


if __name__ == "__main__":
    main()
