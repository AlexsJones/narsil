# The desktop application

narsil can run in a window of its own instead of in the terminal:

```sh
narsil ui            # or: narsil --ui
narsil ui --continue # the latest session of this directory
narsil ui -s <id>    # a session by id
```

It is the same program. The window is a client of the daemon, as the TUI is, so the sessions are the
same ones: start something in the terminal and open it in the window, or the other way round. Closing
the window stops nothing; the daemon carries on.

It has the session list, the conversation with replies as they stream, tool calls with their
output, sending and interrupting, and approvals; and around those:

- **The super bar.** `/` or Ctrl+K (⌘K) slides it out over the message box: every command in the
  TUI's own sections, what each does, how things stand with it now (`now nord`, `on now`) and why one
  does not apply. Typing searches commands, sessions and themes by any letters of their names; the
  arrows move, Tab takes a command into the message, Enter runs it. `/theme`, `/model`, `/provider`
  and `/logs` offer their choices in the bar itself.
- **Sheets** where the TUI has a window: `/model`, `/providers`, `/usage`, `/stats`, `/trace`,
  `/packs`, `/sessions`, `/goals`, `/budget`, `/memory`, `/mcp`, `/agents`, `/doctor`, `/logs`,
  `/config`, `/keys`, `/help`, `/theme`, `/files`, `/ssh`, `/vault`, `/kubeconfig`, `/kubenodes`.
- **Themes.** The TUI's twelve and the system's own light and dark. A theme is tried on as the light
  moves over it and kept with Enter or a click; it is kept in `config.toml`, so the TUI wears it too.
- **The side panel** (Ctrl+. or `/panel`): the goal this session works on, the work of its
  directory, and its subagents, each a click from its own conversation.
- **Pasting.** A paste from a terminal (it carried colour codes, or has prompts in it) or a long one
  becomes a chip over the message, with the colour codes and shared indent gone; a click unfolds it,
  and it is sent fenced as output. A copied image becomes a chip with the picture on it and goes to
  the model; so does an image file dropped on the window, and any other file dropped is named by its
  path.
- **Copying.** Every reply, message, code block and tool output has a Copy button; Ctrl+Shift+C
  copies the last reply as it was written.
- **`!`** at the start of a message runs it as a shell command where the session is, as in the TUI.
- **Of the desktop:** a word from the system when a run ends or asks leave while the window is not
  in front (`NARSIL_UI_QUIET` silences it), links opened in the browser, the window named after its
  conversation, its size kept between openings, and Ctrl +/-/0 to draw everything larger or smaller.

- **Tabs.** Ctrl+T (⌘T) opens another, Ctrl+W closes the one in front (its session goes on), and
  Ctrl+Tab or Ctrl+1…9 go between them; Ctrl+click or middle-click a session to open it in a tab of
  its own. A tab shows when its session is working. They are kept for the next opening.
- **Settings.** `/config` lists every setting of config.toml with its help. A switch is clicked, the
  rest are typed; each is kept in the file as it is changed and read by the daemon at once, what
  narsil will not have is said and put back, and Default returns one to how narsil comes.
- **Sheets that go deeper.** A row of a pack's table opens the page behind it, a node of
  `/kubenodes` opens its pods, warnings and accelerators, a pod its containers and their logs. The
  arrow in the sheet's corner (Alt+←) goes back to where it was opened from, at the place and
  filter it was left; the circle reads it again.

Every command of the TUI is answered in the window: a test holds each one to be, so a command added
to the TUI is noticed here.

`/voice` records with `[voice] record_command` and writes what `transcribe_command` hears into the
message; the message box is ringed red while it records.

Icons for every system are in `desktop/icons/` (`icon.icns`, `icon.ico`, and the PNG sizes Linux
wants), and `desktop/narsil.desktop` is the entry a Linux desktop lists the application by.

## Building it

The window is in the `desktop` feature, which the released binaries do not have: they stay free of
any desktop library, so they run on a server or over SSH.

```sh
cargo build --release --features desktop
```

On Linux that needs the WebKitGTK development packages. On Fedora:

```sh
sudo dnf install webkit2gtk4.1-devel gtk3-devel libsoup3-devel librsvg2-devel openssl-devel
```

On macOS it needs nothing beyond Xcode's command line tools.

A build without the feature still knows `narsil ui`: it starts the desktop build in its place if one
is installed (`narsil-desktop` beside it, or `narsil.app`), and says how to get one if not.

## How it is put together

- `src/view.rs` turns the daemon's messages and events into the items of a conversation. The TUI
  and the window both use it, so a conversation reads the same in each.
- `src/desktop.rs` is the window's own side: the connection to the daemon, the conversation, and
  what each item says, as text or HTML. Markdown is made into HTML here, and any HTML the model wrote
  stays text.
- `src/desktop/native.rs` is what the window has for being on a desktop: themes, images and files
  brought to it, links, notifications, its size.
- `src/desktop/sheets.rs` answers the slash commands, and describes each sheet as blocks (figures,
  bars, tables, lists) from the same parts of narsil the TUI reads.
- `desktop/ui/` is what the web view draws: plain HTML, CSS and JavaScript with no build step and no
  dependencies. It shows what it is sent and reports what the user did.
- `tauri.conf.json` and `build.rs` are for [Tauri](https://tauri.app), which provides the window.
