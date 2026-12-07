<h1 align="center">narsil</h1>

<p align="center"><b>Break it. It reforges.</b></p>

<p align="center">A daemon that keeps your agents working through crashes, reboots and closed terminals, on any model, with every step on record. An agent session engine: the work outlives any single run.</p>

```sh
brew install AlexsJones/narsil/narsil && narsil setup
```

<p align="center">
  <img src="assets/demo.gif" alt="narsil working on a request: the plan with two subagents at work and the activity meter pulsing; the super bar sliding out over the input, walked by section to the files it made and changed and by letter to the MCP servers it has connected to; then the trace of every step, the tokens it used, and the themes tried on from the super bar" width="920">
</p>

<p align="center"><sub>One request, start to finish: the plan and two subagents at work, an MCP tool call among them, the files touched, the MCP servers connected, then the trace of each step, what it used, and a change of colours. A scripted session: <a href="docs/development.md#screenshots">how it is made</a>.</sub></p>

## Why use narsil?

- **Work survives the terminal.** A daemon owns the session, not the window. Close it, kill it
  mid-command, reboot: it picks up where it was. Goals run unattended, and say whether they have
  a finish line.
- **Layer your own on top.** A [pack](docs/packs.md) is a git repository that adds your
  organisation's tools, slash commands and context to the same narsil everyone installs, with
  nothing to fork: `narsil pack add your-org/narsil-pack`. It stays private: whoever can read the
  repository can add it, and none of it ships in narsil. See [Layered](#layered).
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

[Continuity](docs/continuity.md) · [Work and subagents](docs/work.md)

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

## Layered

Your organisation's own layer sits on the narsil everyone installs.

- A [pack](docs/packs.md) is a git repository with a `pack.toml`. It brings MCP servers (tools for
  the agent), slash commands that draw what those tools return as tables you can open row by row,
  and context read into every session. There is nothing to fork and nothing to rebuild.
- It stays yours. A pack is cloned with your own git credentials, so whoever cannot read the
  repository cannot add it, and none of it ships in narsil.
- Nothing runs unseen. Adding a pack shows what it will run and asks first. It is pinned to the
  commit you trusted, and an update shows what changed and asks again.
- `/packs` adds, updates, switches off and removes packs from inside narsil. Each pack's commands
  get their own section of the super bar.

```sh
narsil pack add https://github.com/AlexsJones/narsil-demo-pack   # a demo to try, and to copy
```

<p align="center"><img src="docs/img/pack-view.png" alt="The demo pack's /sites window: five sites in a table, each with its city, stage, racks, machines and a mark for how its machines stand" width="880"></p>

<p align="center"><sub>A pack's command: <code>/sites</code> from the <a href="https://github.com/AlexsJones/narsil-demo-pack">demo pack</a>, a tool's answer drawn as a table. Enter opens a row a page deeper.</sub></p>

<p align="center"><img src="docs/img/pack-trust.png" alt="The /packs window adding the demo pack: its MCP server, its two commands and its context file are listed above the question whether to trust it" width="880"></p>

<p align="center"><sub>Adding one from <code>/packs</code>: what it will run, and the question, before anything is kept.</sub></p>

[Packs](docs/packs.md) · [Make your own](docs/packs.md#make-your-own) · [The demo pack](https://github.com/AlexsJones/narsil-demo-pack)

## Install

```sh
brew install AlexsJones/narsil/narsil     # macOS and Linux
narsil setup                              # choose a backend, store the key, pick a model
narsil                                    # open the TUI in the current directory
```

Or from source: `cargo install --path .`. Later, `narsil update` brings it up to date and restarts the daemon.

```sh
narsil resume [id]                             # reopen an earlier session, with its history
narsil run "how many files are here?"          # one prompt, no TUI
narsil goal add "get the test suite passing"   # unattended work
```

## Documentation

| | |
| --- | --- |
| [Getting started](docs/getting-started.md) | Install, set up, the commands |
| [Configuration](docs/configuration.md) | The files you edit, models, permissions |
| [Continuity](docs/continuity.md) | Stop and resume, crashes, goals, sessions |
| [Work and subagents](docs/work.md) | The work graph, and handing parts of it out |
| [Memory](docs/memory.md) | What is remembered, when it is written, when it comes back |
| [Context cohesion](docs/context.md) | What is in front of the agent at each step, and what is kept out |
| [Obsidian](docs/obsidian.md) | Your vault as the first place to look; closing parts of it |
| [MCP servers](docs/mcp.md) | Notion, Gmail and any other MCP server's tools, signing in, `narsil mcp` and `/mcp` |
| [Packs](docs/packs.md) | Your organisation's own tools, slash commands and context, from a private git repository |
| [Local models](docs/local-models.md) | Which open models your machine can run an agent on, asked of llmfit |
| [Observability](docs/observability.md) | Traces, logs, status and totals |
| [The terminal UI](docs/tui.md) | Tabs, keys, commands, the side panel |
| [Benchmark](docs/benchmark.md) | narsil against Claude Code on one task: score, time, tokens |
| [Development](docs/development.md) | Tests, and how a release is made |

Early software, built and tested on Linux. macOS builds are released but have had little use.

[MIT](LICENSE) licensed.

<p align="center">
  <img src="assets/logo.png" alt="narsil" width="36">
  <br>
  <sub>Narsil: the sword that was broken, and reforged.</sub>
</p>
