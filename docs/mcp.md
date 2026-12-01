# MCP servers

narsil can use the tools of any [MCP](https://modelcontextprotocol.io) server alongside its own. A
server's tools are offered to every session, subagents and goals included, as
`mcp__<server>__<tool>`: Notion's `notion-search` reaches the agent as `mcp__notion__notion-search`.

A server is either remote, reached at a `url` over Streamable HTTP, or local, a `command` that
narsil starts and talks to over stdio.

## Notion

```sh
narsil mcp add notion       # Notion's hosted server, https://mcp.notion.com/mcp
narsil mcp login notion     # approve narsil in the browser
narsil mcp tools notion     # what it offers
```

No API key and no Node: the hosted server signs you in with OAuth, and the agent can then search,
read and write in the workspaces you approved. In the TUI: `/mcp`, enter, type `notion`, enter to
add it, and enter again to sign in.

## Managing servers

From the shell:

```sh
narsil mcp                                   # list: state, sign-in, how many tools
narsil mcp add <name> <url>                  # a remote server
narsil mcp add <name> -- <command> [args...] # a local one
narsil mcp add notion                        # a server narsil knows needs no url
narsil mcp rm <name>                         # remove it, with its sign-in
narsil mcp enable | disable <name>           # offer its tools again, or stop (keeps config and sign-in)
narsil mcp login | logout <name>             # sign in to a remote server, or forget the sign-in
narsil mcp tools <name>                      # connect, list its tools, refresh what sessions get
```

`add` also takes `--env KEY=VALUE` for a local server, `--header "Name: value"` and
`--bearer-env VAR` for a remote one, and `--tool <tool>` (repeatable) to offer only some of a
server's tools. A name is 1 to 24 letters, digits, `-` or `_`; it becomes part of every tool's name.

```
$ narsil mcp
fetch   connected, 1 tool
        uvx mcp-server-fetch
notion  needs sign-in, not signed in, 0 tools
        https://mcp.notion.com/mcp
```

Each change is written to `config.toml` and the running daemon is reloaded, so the next request
has the new set of tools. Without a daemon, `narsil mcp` says so and shows what it has on disk.

### In the TUI

`/mcp` opens a window with every server, where it stands, and a row to add one.

| Key | |
| --- | --- |
| `↑` `↓` (`j` `k`) | choose a server |
| `enter` | the obvious next step: sign in if it needs it, switch it on if it is off, otherwise reconnect |
| `space` | switch it on or off |
| `r` | reconnect and fetch its tools again |
| `l` / `s` | sign in / sign out (remote servers that use OAuth) |
| `x` `x` | remove it, with its sign-in (press twice) |
| `a` | add a server: type `name url`, `name command args…`, or just `notion` |
| `esc` | close |

`●` is connected, `!` needs attention (the line under the list says why), `…` is on its way and
`○` is off. Signing in opens the browser and does not hold the TUI up; while it waits, `enter`
opens the page again and `s` gives up.

<p align="center"><img src="img/mcp.png" alt="The /mcp window: a local server connected with its tools counted, Notion listed and needing sign-in" width="880"></p>

## Configuration

Servers live under `[mcp.servers.<name>]` in `config.toml`:

```toml
[mcp.servers.notion]
enabled = true
url = "https://mcp.notion.com/mcp"

[mcp.servers.fetch]
command = "uvx"
args = ["mcp-server-fetch"]
env = { HTTPS_PROXY = "http://proxy.local:3128" }

[mcp.servers.internal]
url = "https://mcp.example.com/mcp"
bearer_env = "INTERNAL_MCP_TOKEN"
tools = ["search", "get_document"]
timeout_secs = 60
```

| Field | |
| --- | --- |
| `enabled` | offer its tools to sessions (default `true`) |
| `url` | a remote server's Streamable HTTP endpoint |
| `command`, `args`, `env` | a local server: the program, its arguments, extra environment |
| `headers` | extra HTTP headers sent to a remote server |
| `bearer_env` | an environment variable of the daemon's that holds a bearer token |
| `tools` | offer only these of its tools, by the names the server gives them; empty means all |
| `timeout_secs` | how long to wait for one tool call; `0` means 300 |

A server has a `url` or a `command`, not both.

## Signing in

A remote server with no `bearer_env` and no `Authorization` header is signed in to with OAuth, the
way the MCP specification lays it out. narsil finds the server's authorization server, registers
itself there, and opens the browser. The approval comes back to a listener on `127.0.0.1`. Nothing
needs setting up in advance.

The sign-in is kept in `mcp-auth.json` in the config directory, mode 0600, one per server, and is
refreshed when it runs out. Notion issues a new refresh token on every refresh and cancels the
whole grant if an old one is used again, so refreshes take a lock and save the new token before
using it, and the CLI and the daemon never race each other. If a sign-in is refused or revoked, the
server shows `needs sign-in`, and a call to one of its tools fails saying to run
`narsil mcp login <name>` or use `/mcp`.

For a server that takes a token, set `bearer_env` to the name of an environment variable the daemon
can see, which keeps the token out of `config.toml`; or put an `Authorization` header in
`headers`. `mcp-auth.json` is treated like `credentials.toml`: when the agent reads it, it is
told to treat what it holds as a secret ([Credentials](configuration.md#credentials)).

## What the agent sees

- **The same tools from one request to the next.** What each server offers is kept in
  `mcp-tools.json` in the data directory and refreshed when the daemon starts, on reload, and with
  `narsil mcp tools` or `r`. A session gets its tools from there, so a server that is slow or away
  does not change what the model is offered in the middle of a conversation, and after a restart
  the tools are there before any server has answered. A server whose `url` or `command` changes
  loses what was kept until it is reached again.
- **Approval follows the server's own hints.** In `ask` mode, a tool the server marks read-only
  (`readOnlyHint`) runs without asking, like `read_file`; every other call waits for `y`, `a` or
  `n`, with its arguments shown. Goals use `goal_mode`, as for every tool.
- **Results as text.** Text comes through as it is, an embedded text resource as its text, a link
  as its name and uri, and structured content as JSON when there is no text. Images and other
  binary parts are named and left out. A result is cut to `[context] tool_output_limit` like any
  other, and a result the server marks as an error is an error to the agent.
- **What a server says about its tools.** The `instructions` a server gives when it connects are
  kept with its tools and put in the system prompt under `# MCP servers`, one section per server,
  each cut to 4000 characters. Only servers that are on and offer at least one tool are included.
- **Connections are kept.** A connection is made the first time it is needed and reused. A local
  server that exits is started again on the next call, and a remote server on the older protocol
  that has forgotten the session is reconnected once.

`narsil trace` and the TUI show MCP calls like any other tool call, and they count on the `mcp`
channel of the [activity visualiser](tui.md#the-goal-and-work-panel). `narsil logs` has a line for
each server as it connects or fails to, naming the protocol version it speaks.

## Protocol versions

narsil speaks MCP 2026-07-28, the stateless protocol, and falls back to 2025-06-18 for servers
that do not. On connecting it asks `server/discover`; a server that lists 2026-07-28 gets no
handshake and no session, and every request carries the protocol version and narsil's name in its
`_meta`. Any other answer (an unknown method, an HTTP error, no answer within 10 seconds from a
local server) means an older server, and narsil sends `initialize` as before. A server that refuses
the version and lists only versions narsil does not speak is reported as such rather than guessed
at.

Over HTTP, a 2026-07-28 request also names itself in headers (`Mcp-Method`, and `Mcp-Name` for the
tool, prompt or resource), and a tool whose input schema marks parameters with `x-mcp-header` has
them sent as `Mcp-Param-<Name>` headers too, base64-encoded when they are not plain printable ASCII.
A tool with a malformed `x-mcp-header` is left out, with a warning in the log. If the server says
the headers do not match, narsil fetches its tools again and retries the call once.

Not yet supported: a tool that answers that it needs more input from the user
(`input_required`) fails with a message saying so.
