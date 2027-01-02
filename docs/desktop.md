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

![The window on a Mac: sessions and the vault's notes on the left, the conversation, and the plan with its subagents on the right](img/mac.png)

## Installing it

```sh
brew install AlexsJones/narsil/narsil
```

installs the application with the command, on macOS and on Linux. `narsil setup` is not needed: the
application [asks for what it needs](#the-first-opening) the first time it is opened.

| | macOS | Linux |
| --- | --- | --- |
| **The TUI** | `narsil` | `narsil` |
| **The app** | `narsil ui`, or **narsil** in Spotlight, the Launchpad or the Dock (`open -a narsil`) | `narsil ui`, or **narsil** among your applications |

- **On a Mac** it is `narsil.app`, in Applications: open it from Spotlight, the Launchpad or the
  Dock. `narsil ui` in a terminal opens the same application. It is signed for the machine it
  runs on and not with a developer certificate, which Homebrew's install allows for; the first
  time `/voice` is used from the application, macOS asks leave for the microphone.
- **On Linux** it is `narsil-desktop`, beside `narsil`, and `narsil ui` starts it. The first time
  the window opens, narsil lists itself among your applications (an entry in
  `~/.local/share/applications` and icons in `~/.local/share/icons`), so from then on it is also in
  the launcher and has its icon in the dock. `narsil ui --install` does that without opening the
  window, and `narsil ui --uninstall` takes it away, after which it stays away until it is
  installed again. It needs WebKitGTK 4.1, which a GNOME desktop has; elsewhere it is the package
  named `webkit2gtk4.1` or `libwebkit2gtk-4.1-0`, and without it `narsil ui` fails saying that
  `libwebkit2gtk-4.1.so.0` cannot be found.

The `narsil` command itself has no window in it and links no desktop library: it is what runs the
daemon, and it is the whole of narsil on a server. Asked for `narsil ui`, it starts the application.

From a checkout, `make desktop` builds narsil with the window, installs it as `~/.cargo/bin/narsil`,
restarts the daemon on it, and puts it among your applications (on a Mac, as `narsil.app` in
`~/Applications`). See [Building it](#building-it) for what the build needs.

Opened from its icon, the application works in your home directory and is given the desktop's short
`PATH`. It asks your login shell for the `PATH` a terminal would have, so that a daemon it starts, and
the commands the agent runs, find what you have installed; a shell that does not say within a few
seconds leaves the `PATH` as it was, with Homebrew's, cargo's and `~/.local/bin` added. Something
that stops it opening (a `config.toml` that cannot be read, say) is said in a dialog, since
there is no terminal to say it in.

`narsil update` keeps the application with the command ([Updating](getting-started.md#updating)),
and the window can do it itself: see the daemon's light below.

## The first opening

Opened on a narsil that is not set up, the window asks what `narsil setup` would, before anything
else:

![The first page of the setup: the backends to choose from, one marked as having a key in the environment and the local one as running](img/desktop-setup.png)

1. **Backend.** One whose key is in your environment is marked, and so is a model server already
   running on this machine.
2. **Connect.** The API key, or the address of the server. Servers on the usual ports of llama.cpp,
   Ollama, LM Studio and vLLM are found and offered. narsil goes on once the backend has answered.
3. **Model.** From the backend's own list, or an id typed.
4. **Preferences.** Whether to ask before commands and writes, sudo, and an [Obsidian
   vault](obsidian.md).
5. **Check.** The model is asked for a word. If it does not give one, the reason is shown, and any
   step can be gone back to.

Nothing is written until the end: a window closed halfway leaves narsil as it was. A key goes to
`credentials.toml` (mode 0600), the rest to `config.toml`, where anything already there stays, and
the daemon is restarted on them. If `narsil setup` is run in a terminal meanwhile, the window sees
that when it is next in front, and stops asking. Changing sudo's own rules needs a password, so that
part is left to `narsil setup`.

`/wizard` (or `/setup`) opens the same page on a narsil that is set up, to change any of it. The
backend, the model, the permissions and the vault in use are what it starts from, and a key saved
before need not be typed again. Cancel or Esc leaves it with nothing changed; at the last step the
answers are saved and the daemon restarted on them, as the first time.

## What is in it

It has the session list, the conversation with replies as they stream, tool calls with their
output, sending and interrupting, and approvals. Enter sends and Shift+Enter makes a new line; a
run is stopped with Esc or the button, not by Enter in an empty box. Where a key below is given
with Ctrl, on a Mac it is ⌘ (Ctrl is left to the text's own keys), except Ctrl+Tab. Around those:

- **The super bar.** `/` or Ctrl+K (⌘K) slides it out over the message box: every command in the
  TUI's own sections, what each does, how things stand with it now (`now nord`, `on now`) and why one
  does not apply. Typing searches commands, sessions and themes by any letters of their names; the
  arrows move, Tab takes a command into the message, Enter runs it. `/theme`, `/model`, `/provider`
  and `/logs` offer their choices in the bar itself.
- **Sheets** where the TUI has a window: `/model`, `/providers`, `/usage`, `/stats`, `/trace`,
  `/packs`, `/sessions`, `/goals`, `/budget`, `/memory`, `/mcp`, `/agents`, `/doctor`, `/logs`,
  `/config`, `/keys`, `/help`, `/theme`, `/files`, `/ssh`, `/vault`, `/phone`, `/kubeconfig`, `/kubenodes`.
- **Themes.** The TUI's twelve and the system's own light and dark. A theme is tried on as the light
  moves over it and kept with Enter or a click; it is kept in `config.toml`, so the TUI wears it too.
- **The sessions**, down the left, and slid away with Ctrl+B (⌘B) or the button at the head of
  the conversation when the room is wanted for it. They have a search over them (Ctrl+F, ⌘F): a few letters keep the
  sessions named by them, and a moment later the ones whose conversations say the words are
  listed too, each with where; Enter or a click opens it at that place (`narsil sessions find
  <words>` looks the same way from a terminal). A right-click on a
  session offers opening it in a tab, copying its id, and deleting it. Deleting is also the × a
  session shows under the pointer, Delete on one that has the keys, and a button on each row of
  `/sessions`. It is asked about first, saying what goes with it (its messages, its subagents,
  a goal it was still working on, which is cancelled), and a session at work is not deleted
  until it is stopped. *Delete all*, at the head of the list (and at the top of `/sessions`,
  and on a right-click in the list), deletes every session that is not at work: it says how many go and asks first, and deletes
  the ones that were agreed to, not any begun since.
- **The side panel** (Ctrl+. or `/panel`): the goal this session works on, its work, and its
  subagents, each a click from its own conversation. The work is the session's own: what it and
  its subagents planned or took up, in the trees that belongs to, and not what other sessions in
  the same directory are doing; *This directory* beside it lists all of it, and says how much
  more there is. The goal is paused, resumed, budgeted and cancelled from its card; cancelling,
  which cannot be taken back, is asked about first. A click on an item of the plan goes to where
  the conversation last touched it and lights that row; in *This directory*, an item only another
  session worked on opens that session in a tab. Hovering shows what the item says and what came
  of it.
- **The vault** (Ctrl+O, ⌘O), under the sessions when an [Obsidian vault](obsidian.md) is set: its
  notes, found by a few letters of their names as you type and, a moment later, by the words in
  them. A click or Enter opens a note in a sheet, drawn as it reads in Obsidian; its `[[links]]`
  open the notes they name, the notes that link to it are listed beneath, and it can be named in
  the message, or opened in Obsidian or your editor. Parts of the vault closed to narsil are not
  shown.
- **`/vault`** is the vault's connection, its settings and its notes in one sheet. The connection
  says whether the vault is there and, when it is not, why (the machine that serves its drive is
  named); *Look again* asks now. Every `[obsidian]` setting is changed where it stands, and the
  vaults the Obsidian app knows are a click from being the one used. The sheet opens with no vault
  set and with the vault away, which is when its settings are wanted; the notes are under them,
  and the filter finds a note or a setting. When the vault is out of reach, the pane under the
  sessions has a way straight to it.
- **Pasting.** A paste from a terminal (it carried colour codes, or has prompts in it) or a long one
  becomes a chip over the message, with the colour codes and shared indent gone; a click unfolds it,
  and it is sent fenced as output. A copied image becomes a chip with the picture on it and goes to
  the model; so does an image file dropped on the window, and any other file dropped is named by its
  path.
- **Copying.** Every reply, message, code block and tool output has a Copy button; Ctrl+Shift+C
  copies the last reply as it was written. A message also has Retry, which asks that prompt again
  (`/resend` does the same for the last one that got no reply).
- **`!`** at the start of a message runs it as a shell command where the session is, as in the TUI.
  A message that begins with a path (`/var/log/…`) is a message; a `/word` that is no command is
  said to be none, and what was typed stays in the box.
- **Of the desktop:** a word from the system when a run ends or asks leave while the window is not
  in front (`NARSIL_UI_QUIET` silences it), links opened in the browser (the window itself goes
  nowhere but narsil), the window named after its conversation, its size kept between openings,
  and Ctrl +/-/0 to draw everything larger or smaller.
- **The daemon's light** is at the foot of the sidebar, beside the version: green while the
  daemon answers, amber when the daemon is an older narsil than the window, red when it does
  not answer. A click says which narsil the daemon is and how long it has been up, and
  restarts it (sessions and work in flight are kept). An older daemon is told of in words
  once, as the window opens; after that the amber light, with the daemon's version beside
  it, is what says so. When the daemon goes away under an open
  window (restarted from a terminal, updated) the window takes up with the next one by itself.
- **Updating from the window.** When there is a newer release an arrow glows beside the light.
  A click asks first, then updates narsil the way it was installed (as `narsil update` does:
  Homebrew, cargo, or the release's binary), restarts the daemon on the new version, and
  offers to open the window again, which is the old program until it is. To know of a newer
  release the window asks GitHub for the latest one when it opens and a few times a day;
  *Check for updates* in the light's menu asks at once.
- **The bar over the conversation** says where the session works and with which model, and both
  are for clicking: the model opens the choosing of another, and the directory opens the system's
  own window for choosing one (as `/cd` with nothing after it does). With no session yet, the
  directory chosen is where the next one will work.
- **Typing a directory.** After `/cd ` the bar lists the folders that fit what is typed, from where
  the session works now (`../` and `~/` among them). Tab completes the one the light is on, Enter
  goes into it, and Enter on *Work in …* moves there. *Choose a folder…* is the system's window.
- **Tabs.** Ctrl+T (⌘T) opens another, Ctrl+W closes the one in front (its session goes on), and
  Ctrl+Tab or Ctrl+1…9 go between them; Ctrl+click or middle-click a session to open it in a tab of
  its own. A tab shows when its session is working. They are kept for the next opening. While the
  sessions are down the side the open ones are marked there and no strip of tabs says it twice;
  slide the sessions away and the strip is how to go between them.
- **Settings.** `/config` lists every setting of config.toml with its help. A switch is clicked, the
  rest are typed; each is kept in the file as it is changed and read by the daemon at once, what
  narsil will not have is said and put back, and Default returns one to how narsil comes.
- **Packs.** `/packs` does all that `narsil pack` does: see [Packs](#packs) below.
- **Sheets that go deeper.** A row of a pack's table opens the page behind it, a node of
  `/kubenodes` opens its pods, warnings and accelerators, a pod its containers and their logs. The
  arrow in the sheet's corner (Alt+←) goes back to where it was opened from, at the place and
  filter it was left; the circle reads it again.
- **The trace** (`/trace`): what the session did, a step to a row, with everything about the step
  chosen beside it: what the model was sent and said, what the tool was called with, what came
  back. Click a step or walk them with the arrows; the two sides scroll apart. Runs and subagents
  fold at their arrows (or ← and →), "What failed" keeps only that, and Enter, a double click or
  "Show in the conversation" goes to the step where it is in the conversation. While the session
  works, the trace follows it, leaving the step being read where it was.
- **`/usage` and `/stats`** say the few figures that matter first, each with what it is made of;
  then how a whole divides, as one bar shared out (what was sent between cache and new, what a
  call carries, where the time went); then the tables, whose rows unfold: a tool to its slowest
  calls, a request to how its input divides. A slow or failed step in `/stats` opens the trace at
  that step.
- **Long lines** in a file, a log or a pod's output are folded to the width of the sheet. "Wrap
  lines" over the text lets them run on instead, to be scrolled along; the choice is kept.

![The trace: the steps on the left, the step chosen on the right](img/mac-trace.png)

### Packs

`/packs` lists the [packs](packs.md) added, and is where they are looked after. **Add a pack** takes a
repository (`owner/repo`, a git url, or a directory) and, if it is not to be the default branch, a
branch or tag. The pack is cloned and what it will run on your machine is shown; nothing of it is
kept until you say you trust it.

![Adding the demo pack: its MCP server, its commands and its context listed, over the question whether to trust it](img/mac-pack-trust.png)

A click on a pack opens it: its commands (one that needs nothing more said runs at a click, the
others are put in the message to be finished), its servers, and its context. There it is
switched off and on, updated, moved to another branch or tag, and removed. An update or a move shows
what changed and asks again. A clone or a build goes on if the sheet is closed, and `/packs`
comes back to it.

![The demo pack: its two commands, the server and the context it brings, the branch it goes by, and the buttons to switch it off, update and remove it](img/mac-pack.png)

A pack's commands are there as soon as it is added, in the super bar under the pack's name, and gone
as soon as it is switched off; one added with `narsil pack add` in a terminal is taken up when the
bar is next opened. A command that returns a [view](packs.md#drawing-a-view) is drawn as a table, whose rows open.

![The demo pack's sites in a table, each with a light for how its machines stand](img/mac-pack-sites.png)

A repository that asks for a password cannot be reached from the window, as there is nowhere to type
it: add that one with `narsil pack add` in a terminal.

Every command of the TUI is answered in the window: a test holds each one to be, so a command added
to the TUI is noticed here.

`/voice` records with `[voice] record_command` and writes what `transcribe_command` hears into the
message; the message box is ringed red while it records.

The window talks to whatever daemon is running, which may be an older narsil than the window (after
an update that did not restart it): the light says so, and a click restarts it.

Icons for every system are in `desktop/icons/` (`icon.icns`, `icon.ico`, and the PNG sizes Linux
wants), `desktop/narsil.desktop` is the entry a Linux desktop lists the application by, and
`desktop/Info.plist` is what a Mac reads about `narsil.app`. The Linux ones are built into the
program, which is how it can list itself wherever it was installed from.

## Building it

The window is in the `desktop` feature. A build without it is the `narsil` of a release: free of any
desktop library, so it runs on a server or over SSH.

```sh
make desktop                                # build, install, restart the daemon, add the icon
cargo build --release --features desktop    # or only build
```

On Linux that needs the WebKitGTK development packages:

```sh
sudo dnf install webkit2gtk4.1-devel gtk3-devel libsoup3-devel librsvg2-devel openssl-devel   # Fedora
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev   # Debian, Ubuntu
```

On macOS it needs nothing beyond Xcode's command line tools.

The feature builds two programs that are one: `narsil`, with the window in it, and the same under
the name `narsil-desktop`, which is how a release ships it beside a `narsil` without. Run with
nothing after it, `narsil-desktop` opens the window. A `narsil` without the window still knows
`narsil ui`: it starts the desktop build in its place if one is installed (`narsil-desktop` beside
it, or `narsil.app`), and says how to get one if not. [How a release puts the two
together](development.md#releasing).

## How it is put together

- `src/view.rs` turns the daemon's messages and events into the items of a conversation. The TUI
  and the window both use it, so a conversation reads the same in each.
- `src/desktop.rs` is the window's own side: the connection to the daemon, the conversation, and
  what each item says, as text or HTML. Markdown is made into HTML here, and any HTML the model wrote
  stays text.
- `src/desktop/native.rs` is what the window has for being on a desktop: themes, images and files
  brought to it, links, notifications, its size.
- `src/desktop/install.rs` puts narsil among the desktop's applications: the entry and icons on
  Linux, `narsil.app` on a Mac.
- `src/desktop/welcome.rs` and `desktop/ui/welcome.js` are the first opening. What is done with the
  answers is in `src/setup.rs`, which `narsil setup` shares.
- `src/desktop/sheets.rs` answers the slash commands, and describes each sheet as blocks (figures,
  bars, tables, lists) from the same parts of narsil the TUI reads.
- `desktop/ui/` is what the web view draws: plain HTML, CSS and JavaScript with no build step and no
  dependencies. It shows what it is sent and reports what the user did.
- `tauri.conf.json` and `build.rs` are for [Tauri](https://tauri.app), which provides the window.
