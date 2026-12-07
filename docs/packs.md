# Packs

A pack adds your organisation's own functionality to narsil without forking it: tools the agent
can use, slash commands that draw what those tools return, and context every session reads. It is
a git repository with a `pack.toml` at its root. Keep it private on your own git host. narsil clones
it with your own git credentials, so anyone who cannot read the repository cannot add the pack, and
nothing of it is in the narsil you installed.

```sh
brew install AlexsJones/narsil/narsil
narsil pack add acme/narsil-acme       # owner/repo on GitHub, cloned over SSH; or any git url or path
```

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

A running daemon picks up a change at once. A TUI that is already open picks up new slash commands
when it is next started.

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

| | |
| --- | --- |
| `a`, or enter on the last row | Add a pack: type where to clone it from, then a branch or tag if not the default |
| space | Switch the selected pack off or on |
| `u` / `U` | Update the selected pack / every pack |
| `x`, twice | Remove the selected pack |
| `r` | Read the packs again |

Adding and updating show what the pack will run, as on the command line, and ask in the window:
`y` trusts it, and `n` or esc does not. The window stays while a clone or a build is under way. A
repository that asks for a password or passphrase cannot be reached from here, as there is nowhere
to type it: add that one with `narsil pack add` in a terminal. To move a pack to another branch or
tag, use `narsil pack update <name> --rev`.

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
requires = "0.21"                    # the oldest narsil it works with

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
    {"cells": ["osl1", 12, "ready"], "status": "ok",
     "open": {"tool": "get_site", "input": {"stage": "stg", "id": "osl1"}}},
    {"cells": ["glo1", 3, "provisioning"], "status": "busy"}
  ],
  "notes": ["1 site is not ready"]
}
```

- `status` marks a row: `ok` ●, `warn` !, `bad` ✕, `off` ○, `busy` ….
- `open` makes the row open: enter calls that tool **on the same server** with that input and shows
  the answer a page deeper. The tool must be one the server marks read-only (`readOnlyHint`), or
  one a command of the pack names: narsil calls nothing else without asking, and here there is
  nobody to ask. Esc comes back up. The window's title keeps the trail (`Sites · stg ›
  osl1`). A page can return another view, so a pack can follow its own links as far as it likes.
- `/` filters the rows, and `r` calls the tool again.

Return text alongside the view (in `content`) so that the agent, which reads text, gets something
useful when it calls the same tool. A view is for you; the text is for the model.

A command's call is made by the daemon for you, outside any session, so it is not part of a
session's trace. If a server asks a question while answering (MCP elicitation), the question is
declined, because nobody is in a session to answer it. Keep the tools behind commands read-only.

Only a pack's own servers are called this way, and only the tools the pack lets them offer
(`tools`). A window waits on one call at a time: calling again (`r`, another page, another
command) stops the call before, as does closing narsil.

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
