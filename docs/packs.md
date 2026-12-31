# Packs

A pack adds your organisation's own functionality to narsil without forking it: tools the agent
can use, slash commands that draw what those tools return, and context every session reads. It is
a git repository with a `pack.toml` at its root. Keep it private on your own git host. narsil clones
it with your own git credentials, so anyone who cannot read the repository cannot add the pack, and
nothing of it is in the narsil you installed.

It is how narsil is layered: your organisation's own layer sits on the narsil everyone installs.

- **Nothing to fork, nothing to rebuild.** A pack brings MCP servers (tools for the agent), slash
  commands that draw what those tools return as tables you can open row by row, and context.
- **It stays yours.** Whoever cannot read the repository cannot add the pack, and none of it ships
  in narsil.
- **Nothing runs unseen.** Adding a pack shows what it will run and asks first. It is pinned to the
  commit you trusted, and an update shows what changed and asks again.
- **Managed from inside narsil.** `/packs` adds, updates, switches off and removes packs, and each
  pack's commands get their own section of the super bar.

```sh
brew install AlexsJones/narsil/narsil
narsil pack add acme/narsil-acme       # owner/repo on GitHub, cloned over SSH; or any git url or path
```

To see one before writing one, add the [demo pack](https://github.com/AlexsJones/narsil-demo-pack),
a made-up inventory of sites, racks and machines. It is public, small enough to read in a few
minutes, and meant to be copied: see [Make your own](#make-your-own).

```sh
narsil pack add https://github.com/AlexsJones/narsil-demo-pack
```

<p align="center"><img src="img/pack-view.png" alt="The demo pack's /sites window: five sites in a table, each with its city, stage, racks, machines and a mark for how its machines stand" width="880"></p>

`narsil pack add` clones the pack and shows what it will run on your machine: its build command, its
MCP servers, its slash commands, and its context files with roughly what they add to every call.
Nothing is kept until you say yes.

```
acme at 3f9c2a17e0: Acme's inventory and sites
  builds with:   cargo build --release --locked
  MCP server:    acme-inv  (/Users/you/.local/share/narsil/packs/acme/target/release/acme-inv)
  command:       /sites <stage>  (acme-inv.list_sites)
  context:       context/acme.md  (about 900 tokens on every call)
Its servers and build run as you, with your credentials. Trust it? [y/N]
```

| | |
| --- | --- |
| `narsil pack list` | The packs added, what each brings, and whether it is in use |
| `narsil pack add <source> [--rev R] [--yes]` | Clone, show, ask, build, keep |
| `narsil pack update [name] [--rev R] [--yes]` | Fetch, show the commits and files that changed, ask again |
| `narsil pack disable` / `enable <name>` | Stop using a pack, keeping it; use it again |
| `narsil pack remove <name>` | Remove the pack and its clone |

A running daemon picks up a change at once, and so does the desktop application. A TUI that is
already open picks up new slash commands when it is next started.

`narsil pack update` with no name updates every pack. One that cannot be updated is reported and
the others still are; the command then fails, naming those left behind. An update that stops for
any reason (you say no, there is no terminal to ask on, the new version does not build) leaves the
clone at the commit you trusted, so the pack stays in use as it was. The new version is looked at
beside the clone, and the clone moves only once you have said yes.

A pack added with `--rev` goes by that branch or tag from then on: one added at `v1.2` stays there
when every pack is updated, until you move it with `narsil pack update <name> --rev v1.3`. `--rev`
is for one pack, so it needs the name. `narsil pack list` shows what each pack follows.

Two packs may not bring a command of the same name, nor servers that come to the same name
(`<pack>-<server>`). The second is refused when it is added. If two that clash are both there,
the one whose name sorts later is not used, and `narsil pack list` says why. The same holds for a
server in your own config.toml: a pack with a server of that name is refused, or is not used while
the two are both there, so that its commands never call a server it did not bring.

`narsil pack remove` also removes what was kept to sign in to the pack's servers.

## In the TUI

`/packs` (in the super bar under System) is the same in a window. It lists the packs with what the
selected one brings, or why it is not in use.

<p align="center"><img src="img/packs.png" alt="The /packs window: the demo pack listed as on, at its commit, with the server, the two commands and the context file it brings" width="880"></p>

| | |
| --- | --- |
| `a`, or enter on the last row | Add a pack: type where to clone it from, then a branch or tag if not the default |
| space | Switch the selected pack off or on |
| `u` / `U` | Update the selected pack / every pack |
| `x`, twice | Remove the selected pack |
| `r` | Read the packs again |

Adding and updating show what the pack will run, as on the command line, and ask in the window:
`y` trusts it, and `n` or esc does not.

<p align="center"><img src="img/pack-trust.png" alt="The /packs window adding the demo pack: its MCP server, its two commands and its context file are listed above the question whether to trust it" width="880"></p>

The window stays while a clone or a build is under way. A
repository that asks for a password or passphrase cannot be reached from here, as there is nowhere
to type it: add that one with `narsil pack add` in a terminal. To move a pack to another branch or
tag, use `narsil pack update <name> --rev`, or the desktop application.

## In the desktop application

`/packs` in [the window](desktop.md#packs) does the same with a pointer, and moves a pack to another
branch or tag as well. Its commands can be used as soon as a pack is added.

<p align="center"><img src="img/mac-packs.png" alt="The Packs sheet of the desktop application: the demo pack, on, with its commands and where it is from, and the fields to add another" width="880"></p>

## What is trusted

`packs.toml`, next to config.toml, records each pack's source and the commit you trusted. The clone
lives under narsil's data directory, checked out at that commit. A pack whose clone is at any other
commit is not used, and `narsil pack list` says why. `narsil pack update` is the only way to move a
pack on, and it shows what changed first.

What you are shown before trusting a pack is everything its servers are given: the program or url,
the environment variables and their values, the names of the headers sent, the variable a bearer
token is read from, the scopes it signs in for, and any limit on its tools or how long they are
waited for. A server that sets `server_approves`, so that in `ask` mode its tools
run without narsil asking you first, is marked with a `!` line saying so.

If packs.toml cannot be read (a slip in editing it by hand), no pack is used, and every command
that would change it refuses until it is mended, so that it is never written over.

Pinning means narsil never starts running new code from a pack without asking you. It is not
protection against someone who can already write to your home directory: they could just as well
edit config.toml.

A pack's servers run as you. They can use whatever you can: your organisation's CLI login, your
cloud credentials, your kubeconfig. narsil keeps no secrets for a pack. If a server needs you signed
in, it should use the login that is already on the machine and say how to sign in when you are not.

## pack.toml

```toml
name = "acme"                        # 1-16 lowercase letters, digits or -
description = "Acme's inventory and sites"
requires = "0.22"                    # the oldest narsil it works with

[build]                              # run in the pack's directory once trusted, on add and update
command = ["cargo", "build", "--release", "--locked"]

[mcp.servers.inv]                    # known to narsil as acme-inv; tools reach the agent as mcp__acme-inv__*
command = "${PACK}/target/release/acme-inv"
args = ["serve"]
env = { ACME_CACHE = "${PACK}/.cache" }

[[commands]]
name = "/sites"
args = "<stage>"                     # the hint shown as it is typed
does = "Acme's sites in a stage, and what runs in them"
tool = "list_sites"                  # server = "inv" when the pack has more than one
input = { stage = "$1" }

[context]
files = ["context/acme.md"]
```

- **`[mcp.servers.*]`** takes everything an [MCP server](mcp.md) in config.toml takes: a local
  `command` (stdio) or a remote `url`. `${PACK}` in `command`, `args`, `env`, `url` and `headers` is
  the pack's directory. Its servers are listed in `/mcp` and `narsil mcp list` with the pack's name
  beside them. They are never written to config.toml; to stop one, disable the pack.
- **`[[commands]]`** each call one tool. In `input`, `$1`, `$2` and so on are the words typed after
  the command, up to `$9`, and `$*` is everything typed. A value that is only `$N`, where fewer
  words were typed, is left out (of a list as well, which is then shorter), so the tool's own
  default (or its complaint) decides. What was typed is put in as it is: a `$1` in it is text. A
  pack may not take a name narsil uses for its own commands. Pack commands appear in completion, in `/help` under "From
  packs", and in the super bar in a section named after the pack.
- **`[context]`** files are read into each session's instructions after your own `AGENTS.md`, under
  `# From the acme pack (context/acme.md)`. They are carried on every call, so a pack may add at most
  32 KiB. Use them for what the agent would otherwise get wrong: what your organisation's words mean,
  which things are easily confused, and which tool answers which question.
- **`[build]`** runs as you, after you have trusted the pack. If it fails, nothing is kept (on add)
  or the pack stays where it was (on update): the clone goes back to the commit you trusted and
  that commit is built again, so what the failed build wrote is not left in its place. A pack
  written in Rust can build its server here. A pack can also download a release asset here
  instead, if you would rather not need a toolchain.

## Drawing a view

A command opens a window showing what the tool returned. If the tool's result has `structuredContent`
carrying `"narsil.view": 1`, the window draws it as a table. Otherwise it shows the tool's text.

```json
{
  "narsil.view": 1,
  "title": "Sites · stg",
  "subtitle": "inventory.stg.acme.internal",
  "columns": ["Site", "Racks", "Status"],
  "rows": [
    {"cells": ["ald1", 12, "ready"], "status": "ok",
     "open": {"tool": "get_site", "input": {"stage": "stg", "id": "ald1"}}},
    {"cells": ["brk1", 3, "provisioning"], "status": "busy"}
  ],
  "notes": ["1 site is not ready"]
}
```

- `status` marks a row: `ok` ●, `warn` !, `bad` ✕, `off` ○, `busy` ….
- `open` makes the row open: enter calls that tool **on the same server** with that input and shows
  the answer a page deeper. The tool must be one the server marks read-only (`readOnlyHint`), or
  one a command of the pack names: narsil calls nothing else without asking, and here there is
  nobody to ask. Esc comes back up. The window's title keeps the trail (`Sites · stg ›
  ald1`). A page can return another view, so a pack can follow its own links as far as it likes.
- `/` filters the rows, and `r` calls the tool again.

<p align="center"><img src="img/pack-open.png" alt="A rack of the demo pack's site ald1, opened from the sites window: its machines with their role, CPUs, GPUs and state, and the trail Sites, ald1, r02 in the title" width="880"></p>

Return text alongside the view (in `content`) so that the agent, which reads text, gets something
useful when it calls the same tool. A view is for you; the text is for the model.

A command's call is made by the daemon for you, outside any session, so it is not part of a
session's trace. If a server asks a question while answering (MCP elicitation), the question is
declined, because nobody is in a session to answer it. Keep the tools behind commands read-only.

Only a pack's own servers are called this way, and only the tools the pack lets them offer
(`tools`). A window waits on one call at a time: calling again (`r`, another page, another
command) stops the call before, as does closing narsil.

## Make your own

The quickest way is to copy the [demo pack](https://github.com/AlexsJones/narsil-demo-pack): a
`pack.toml`, a server of under 200 lines of Python with no dependencies, the JSON it reads, and a
page of context. Its README walks through each file.

1. **Copy it and rename it.** Set `name` in `pack.toml` to your own. The server becomes
   `<name>-<server>` and its tools `mcp__<name>-<server>__*`.
2. **Write the tools** over what your organisation has: an inventory API, a CLI, a database. See
   [Writing the server](#writing-the-server). If the server needs compiling or installing, give
   `pack.toml` a `[build]` command.
3. **Return a view** from the tools behind slash commands, with text beside it for the agent: see
   [Drawing a view](#drawing-a-view). Mark the tools that only read with `readOnlyHint`.
4. **Add the commands** to `pack.toml`: a name, the tool it calls, and how what is typed fills the
   tool's input.
5. **Write the context**: what your organisation's words mean and which tool answers which
   question. It is carried on every call, so keep it short.
6. **Try it from your checkout.** A pack is pinned to a commit, so commit first:

   ```sh
   git commit -am "my pack"
   narsil pack add ~/code/my-pack
   narsil pack update my-pack          # after each further commit
   ```

   Start narsil again to see its commands. They are in completion, in `/help`, and in a section of
   the super bar named after the pack:

   <p align="center"><img src="img/pack-super.png" alt="The super bar with a Demo section after narsil's own, holding the demo pack's /sites and /site commands" width="880"></p>

7. **Push it to a private repository** on your own git host. Colleagues add it with
   `narsil pack add your-org/your-pack`, and move to a new version with `narsil pack update`,
   which shows what changed and asks again.

## Writing the server

Any MCP server works, in any language, as long as it starts from the pack's own directory or from
what `[build]` makes there. A small Rust binary keeps to narsil's one-binary-nothing-to-install
habit. Whatever the language, the server:

- answers `tools/list` with its tools, marking the read-only ones with `readOnlyHint`, so that the
  agent can call them without asking in `ask` mode;
- returns `structuredContent` with a view for the tools behind slash commands, and text for every
  tool;
- takes the user's existing credentials from the machine, and says plainly how to sign in when they
  are missing (the window shows that message as it is).
