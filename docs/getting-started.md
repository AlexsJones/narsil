# Getting started

## Install

One line, on macOS and on Linux:

```sh
brew install AlexsJones/narsil/narsil
```

It installs the `narsil` command and the [desktop application](desktop.md) together.

or from source, with a Rust toolchain:

```sh
cargo install --path .                    # the command alone: puts `narsil` in ~/.cargo/bin
make desktop                              # the command and the application
```

## Set up

narsil needs a backend, its key and a model. Say which in the window or in the terminal; once is
enough for both.

- **In the application**, open it: `narsil ui`, or its icon. The first time, it [asks for what it
  needs](desktop.md#the-first-opening), and `narsil setup` is not needed.
- **In the terminal**, run `narsil setup`. It asks the same, and can also arrange for sudo to work
  without a password. On a server, or to change backend later, this is the one to use.

![The first page of the setup in the window: the backends to choose from](img/desktop-setup.png)

## Open it

In the terminal or in a window:

| | macOS | Linux |
| --- | --- | --- |
| **The TUI** | `narsil` | `narsil` |
| **The app** | `narsil ui`, or **narsil** in Spotlight, the Launchpad or the Dock (`open -a narsil`) | `narsil ui`, or **narsil** among your applications |

```sh
narsil                        # the TUI, in the current directory
narsil ui                     # the desktop application, there
narsil -c                     # carry on the latest session of this directory (narsil ui -c in the window)
```

The terminal and the window are two ways into the same thing: a daemon runs the sessions, and
either shows them. Use whichever suits the moment, or both at once. The `narsil` command has no
window in it and links no desktop library, so the same install is at home on a server; on a
desktop, `narsil ui` starts the application beside it. On Linux the application needs WebKitGTK
4.1, which a GNOME desktop has ([elsewhere](desktop.md#installing-it)).

narsil talks to Anthropic directly, and to everything that speaks OpenAI-style chat completions:
OpenAI, Gemini, OpenRouter, DeepSeek, Mistral, Groq, xAI, and local servers such as llama.cpp,
Ollama, LM Studio and vLLM.

`narsil run` lays its output out for reading when it is on a terminal: each step the agent takes on
a line of its own with what it came to beneath, a request for your leave shown in full, and the answer
flowed to the window. Into a pipe or a file it writes the answer alone on standard output, as plain
text, with the steps on standard error.

## Updating

```sh
narsil update            # update narsil, then restart the daemon on the new version
narsil update --check    # only say whether there is a newer release
```

It updates narsil the way it was installed: `brew upgrade` if Homebrew put it there, `cargo install`
again from the same checkout or repository if cargo did, and for a binary downloaded from a release,
the latest release's binary for this machine, checked against the published checksums and swapped
in. The daemon is then restarted so that the new version is the one running: sessions and work in
flight are suspended and picked up again. `--no-restart` leaves the daemon as it is.

The desktop application is updated with the command, whichever way that is: Homebrew upgrades
both, cargo builds narsil again with the features it was installed with (so what `make desktop`
installed stays a desktop build), and beside a downloaded `narsil` its `narsil-desktop` is replaced
from the same archive. A `narsil.app` put in Applications by hand is not: replace it with the one
in the release's archive.

In the window the same update is a click: an arrow glows beside [the daemon's
light](desktop.md#what-is-in-it) when there is a newer release.

If narsil is updated some other way, `narsil restart` (or `/daemonrestart` in the TUI, or the
daemon's light in the window) does the second half; the TUI, the window and `narsil status` say
when the daemon is older than the program on disk.

## Commands

<p align="center"><img src="img/run.png" alt="narsil run in a shell: the steps it took, the answer, and what it used" width="880"></p>

<p align="center"><sub>One prompt from the shell: the steps, the answer, what it used, and how to go back to the session.</sub></p>

```sh
narsil start | stop | restart | status     # the daemon (the TUI starts it on demand)
narsil update [--check]                    # update narsil and restart the daemon
narsil ui [-c | -s <id>]                   # the desktop application (--install / --uninstall: its place among your applications)
narsil -c                                  # continue the latest session in this directory
narsil resume [id]                         # pick an earlier session, or open one by id
narsil sessions list | find <words>        # the sessions there are, or the ones in which something was said
narsil run "how many files are in this directory?"      # one prompt, no TUI
narsil goal add "get the test suite passing and keep it green"   # unattended work
narsil goal list | show | pause | resume | cancel
narsil memory list | add | search | rm | sync | restore
narsil work [item title]                    # this directory's work graph, or one item in full
narsil config path | show | edit [config|soul|agents]
narsil mcp list | add | login | tools | rm # MCP servers: Notion, Gmail, or any other
narsil pack list | add | update | disable | enable | remove   # your organisation's own tools, from git
narsil ssh list | add | test | rm          # machines to work on over SSH, with nothing installed there
narsil --ssh devbox                        # the TUI at work on one (also: run --ssh, goal add --ssh)
narsil doctor                              # config, backend reachability, daemon, sudo
narsil trace [id]                          # the tree of what a session or goal did, with timings
narsil stats --since 24h                   # time and tokens per model, time and failures per tool
narsil usage [id]                          # tokens a session used: in, cached, out, by request
narsil service install                     # systemd user unit (launchd on macOS): restart on crash, start at login
```

## Your organisation's own layer

A [pack](packs.md) adds tools, slash commands and context of your own to narsil, from a git
repository, with nothing to fork. To see one, add the demo pack, start narsil again, and type
`/sites`:

```sh
narsil pack add https://github.com/AlexsJones/narsil-demo-pack
```

<p align="center"><img src="img/pack-open.png" alt="A rack of the demo pack's site ald1, opened from the sites window: its machines with their role, CPUs, GPUs and state, and the trail Sites, ald1, r02 in the title" width="880"></p>

`/packs` inside narsil does the same, and [Packs](packs.md#make-your-own) shows how to make one.

Next: [configuration](configuration.md), [packs](packs.md), [the terminal UI](tui.md), [the desktop application](desktop.md).
