<h1 align="center">narsil</h1>

<p align="center"><b>Break it. It reforges.</b></p>

<p align="center">
  <img src="docs/img/mac-tour.gif" alt="narsil's desktop application on a Mac: a request is typed and worked on, its plan and two subagents ticking off on the right; the trace of every step is walked through; a pack is added, shown and trusted, and its table of sites opened; then the whole window changes colours, theme by theme" width="920">
</p>

```sh
brew install AlexsJones/narsil/narsil && narsil ui
```

<p align="center">
  <img src="docs/img/overview.png" alt="the same narsil in a terminal: the files it is touching on the left, the conversation with each tool call in the middle, and on the right the objective, its plan with two subagents at work, and a meter of what narsil is doing" width="920">
</p>

<p align="center">A daemon that keeps your agents working through crashes, reboots and closed terminals, on any model, with every step on record. An agent session engine: the work outlives any single run.</p>

One line installs both, on macOS and Linux:

| | macOS | Linux |
| --- | --- | --- |
| **In a window** (the app) | `narsil ui`, or open **narsil** from Spotlight or the Launchpad (`open -a narsil`) | `narsil ui`, or open **narsil** from your applications |
| **In the terminal** (the TUI) | `narsil` | `narsil` |

## Use it however you want

narsil is one daemon and several ways in. The daemon does the work; what you look at it through is
up to you, and can change from one minute to the next, because every way in shows the same sessions.

- **In the terminal.** `narsil` opens the [TUI](docs/tui.md): the whole of narsil from the
  keyboard, over SSH as well as on your own machine.
- **In a window.** `narsil ui` opens the [desktop application](docs/desktop.md), which Homebrew
  installs beside the command: the same commands and the same sessions, with a pointer, tabs, a
  trace you can click through, your vault's notes beside the conversation, and images pasted or
  dropped in.
- **From your phone.** The [Android app](docs/phone.md) shows the same sessions over your own
  Tailscale network: read them, talk in them, stop them, and answer what the agent asks. `/phone`
  in the terminal or the window turns it on and shows the QR code to pair by, and both show when a
  phone is connected and which session it is in.
- **From a script.** `narsil run "…"` sends one prompt and prints the answer, and `narsil goal add`
  leaves work to be done unattended.

Start something in the terminal and open it in the window, close the window and carry on over SSH
or from your phone somewhere else: nothing stops when what you were looking through closes.

<p align="center">
  <img src="assets/demo.gif" alt="narsil working on a request: the plan with two subagents at work and the activity meter pulsing; the super bar sliding out over the input, walked by section to the files it made and changed and by letter to the MCP servers it has connected to; then the trace of every step, the tokens it used, and the themes tried on from the super bar" width="920">
</p>

<p align="center"><sub>One request, start to finish: the plan and two subagents at work, an MCP tool call among them, the files touched, the MCP servers connected, then the trace of each step, what it used, and a change of colours. A scripted session: <a href="docs/development.md#screenshots">how it is made</a>.</sub></p>

## Why use narsil?

- **Work survives the terminal.** A daemon owns the session, not the window. Close it, kill it
  mid-command, reboot: it picks up where it was. Goals run unattended, and say whether they have
  a finish line.
- **Work on a machine without installing anything on it.** [`/ssh`](docs/ssh.md) moves a session
  to a host: its shell and file tools act there over your own ssh, and the memory, the plan and
  the record of every step stay with you.
- **It is in your pocket, and still on your machine.** A [paired phone](docs/phone.md) reaches the
  daemon over your tailnet: nothing is opened to the internet and nobody else's server is in
  between. Allow or deny a command from wherever you are, while the work stays on your computer.
- **Layer your own on top.** A [pack](docs/packs.md) adds your organisation's tools, slash
  commands and context from a private git repository, with nothing to fork.
- **It remembers in files you can read.** What it knows and what it is doing are Markdown notes,
  in your Obsidian vault if you have one. Dead ends are written down so it doesn't repeat them.
- **You can see everything it did, and what it cost.** A trace of every step, and a receipt under
  every request: calls, tokens, how much was cached. Checked against what five providers report.
- **Any model, hosted or local.** Switch mid-task, including between providers. It will tell you
  which local model your machine can run an agent on.
- **More engine, less weight.** Pi leaves out subagents and plans; narsil ships both, with MCP
  sign-in and unattended goals. Hermes runs on a Python stack; narsil is one Rust binary with
  nothing else to install. Claude Code carries 25 to 30 thousand tokens on every call; narsil
  carries about 7 thousand, and on a first [benchmark](docs/benchmark.md) it matched Claude Code
  for accuracy and speed.

A model on its own forgets what it was doing when it stops, loses the thread when its context fills,
and cannot show you what it did. Other agent tools wrap a model call; narsil is a session engine:
the session is a durable thing the daemon owns — journalled step by step, resumable after a crash,
compacted and continued, handed between models — so the work outlives any single run. It supplies
that continuity and otherwise stays out of the
way: it works with any model, keeps what it knows in Markdown files you can open and edit, and when
it has something to say to the agent it prefers a line added to what the agent already sees over
another model call.

## Continuity

Work survives whatever interrupts it.

- Every step is on record before it runs, so a session can be stopped and resumed, comes back after
  a crash or a `kill -9`, and can work on a goal overnight with nobody at the keyboard.
- A larger task is a graph of work items with dependencies. Each is taken, done and closed with
  evidence, so a new session picks up where the last one stopped, without the old conversation.
- A question for you holds up only what depends on it. Answer it in its note and the goal carries on.

[Goals and work, in practice](docs/goals.md) · [Continuity](docs/continuity.md) · [Work and subagents](docs/work.md)

## Context cohesion

The agent starts each step with what bears on it, and without the rest.

- Memory is linked notes. Lessons and dead ends are written down as the work goes and put back in
  front of the agent before it tries the same thing twice.
- When a long conversation is compacted, the plan and its progress are still there on the other
  side. A subagent is handed its piece: the item, why it exists, and what it rests on.
- With an Obsidian vault, your own notes are the first place it looks, and the parts you close to
  it stay closed.
- Notion, Gmail, and any other [MCP server](docs/mcp.md), adds its tools beside narsil's own. Sign
  in once from `/mcp`; each server can be switched off without touching the rest.

[Context cohesion](docs/context.md) · [Memory](docs/memory.md) · [Obsidian](docs/obsidian.md) · [MCP](docs/mcp.md)

## Observability

You can see what it did, what it is doing, and whose work each line is.

- `narsil trace` prints the tree that was walked: each decision, the tools it led to, the time and
  the tokens. `/trace` shows it live.
- Every log line, status line and total names its session, subagent and goal the same way, so one
  id finds everything about a run: `narsil logs --session <id>`.
- Every request ends with what it used: calls, tokens in and out, how much was cached. `/usage`
  breaks it down, including what narsil itself adds to each call.
- The plan, who holds which item, and what each subagent is doing now are in the side panel. What
  the agent knows and what there is to do are files, not rows in a database you cannot read.
- Under the plan, an activity meter shows the last hour of calls to the model, files, the shell,
  the vault and MCP servers, so you can tell at a glance what it has been busy with.
- `/kubenodes` opens a window on the cluster behind kubeconfig — read with kube-rs, so no kubectl
  needed. One node a box, each GPU in it a bar coloured by how busy it is (from DCGM, where the
  node runs it); open a node for its GPUs, warnings and pods, searched, sorted and grouped by
  owner, and a pod for its containers, events and logs. The same cluster sits as a strip in the
  side panel, and a click pops it out. `/kubeconfig` chooses the context it is all read through
  (a kind cluster, then back) without touching the kubeconfig:

<p align="center"><sub><code>/kubenodes</code>: the cluster behind kubeconfig, a node a box; the yellow one is not ready.</sub></p>

[Observability](docs/observability.md) · [The terminal UI](docs/tui.md#kubernetes)

## Install

One line installs narsil, on macOS and on Linux:

```sh
brew install AlexsJones/narsil/narsil
```

Then open it. There is nothing to run first for the application: the first time it opens it [sets
narsil up](docs/desktop.md#the-first-opening), asking for a backend, its key and a model. To use
only the terminal, `narsil setup` asks the same there. Either is enough for both, and both show the
same sessions:

| | macOS | Linux |
| --- | --- | --- |
| **The TUI** | `narsil` | `narsil` |
| **The app** | `narsil ui`, or **narsil** in Spotlight, the Launchpad or the Dock (`open -a narsil`) | `narsil ui`, or **narsil** among your applications |

Homebrew installs both: the `narsil` command, and the desktop application (`narsil.app` in
Applications on a Mac; on Linux `narsil-desktop` beside the command, which lists itself among your
applications the first time `narsil ui` opens it). The command links no desktop library, so the
same install is at home on a server. On Linux the application needs WebKitGTK 4.1, which a GNOME
desktop has ([elsewhere](docs/desktop.md#installing-it)).

Or from source: `cargo install --path .` for the command alone, `make desktop` for the command and
the application ([what that needs](docs/desktop.md#building-it)).

Later, `narsil update` brings narsil up to date the way it was installed, the application with it,
and restarts the daemon; in the window, an arrow beside the daemon's light does the same when
there is a newer release.

To use narsil from a phone as well, put the Android app on it (Android 8 and later, a preview for
now: open [narsil.apk](https://github.com/AlexsJones/narsil/raw/android-preview/narsil.apk) on the
phone), have [Tailscale](https://tailscale.com) on both, and pair them
([more](docs/phone.md#turning-it-on)):

```sh
narsil phone on       # listen, and have tailscale put it on your tailnet
narsil phone pair     # a QR code for the app to scan (or /phone pair inside narsil)
```

```sh
narsil -c                                      # carry on the latest session here (narsil ui -c in the window)
narsil resume [id]                             # reopen an earlier session, with its history
narsil sessions find <words>                   # the sessions in which something was said
narsil run "how many files are here?"          # one prompt, no TUI
narsil goal add "get the test suite passing"   # unattended work
```

## Documentation

**Tutorials**: start here.

| | |
| --- | --- |
| [Getting started](docs/getting-started.md) | Install, set up, the commands |
| [Goals and work, in practice](docs/goals.md#a-goal-from-start-to-finish) | A goal from start to finish: where it ends, its waypoints, jumping to one |

**How-to guides**: getting a particular thing done.

| | |
| --- | --- |
| [Goals and work: recipes](docs/goals.md#recipes) | See what is in flight, pause or cancel a goal, clear or change a plan, pick up in another session |
| [MCP servers](docs/mcp.md) | Notion, Gmail and any other MCP server's tools, signing in, `narsil mcp` and `/mcp` |
| [Another machine over SSH](docs/ssh.md) | Work on a host with nothing installed on it: `/ssh`, `narsil --ssh`, hosts, signing in |
| [From a phone](docs/phone.md) | The Android app: your sessions from a phone, over your tailnet, and the protocol it speaks |
| [Packs](docs/packs.md) | Your organisation's own tools, slash commands and context, from a private git repository |
| [Obsidian](docs/obsidian.md) | Your vault as the first place to look; closing parts of it |
| [Local models](docs/local-models.md) | Which open models your machine can run an agent on, asked of llmfit |
| [Development](docs/development.md) | Tests, and how a release is made |

**Explanation**: how it works, and why.

| | |
| --- | --- |
| [Goals and work: how to think about it](docs/goals.md#how-to-think-about-it) | When a goal is needed, what a plan is without one, and what crosses from one session to the next |
| [Continuity](docs/continuity.md) | Stop and resume, crashes, goals, sessions |
| [Work and subagents](docs/work.md) | The work graph, and handing parts of it out |
| [Memory](docs/memory.md) | What is remembered, when it is written, when it comes back |
| [Context cohesion](docs/context.md) | What is in front of the agent at each step, and what is kept out |
| [Benchmark](docs/benchmark.md) | narsil against Claude Code on one task: score, time, tokens |

**Reference**: looking something up.

| | |
| --- | --- |
| [Configuration](docs/configuration.md) | The files you edit, models, permissions |
| [The terminal UI](docs/tui.md) | Tabs, keys, commands, the side panel |
| [The desktop application](docs/desktop.md) | The same sessions in a window: the super bar, sheets, tabs, the trace, your vault |
| [Observability](docs/observability.md) | Traces, logs, status and totals |
| [Goals and work: the commands](docs/goals.md#reference) | `narsil goal`, `narsil work`, and the slash commands beside them |

Early software, built and tested on Linux. macOS builds are released and built in CI but have had little use, and the desktop application is new on both: on a Mac it is not yet signed with a developer certificate.

[MIT](LICENSE) licensed.

<p align="center">
  <img src="assets/logo.png" alt="narsil" width="36">
  <br>
  <sub>Narsil: the sword that was broken, and reforged.</sub>
</p>
