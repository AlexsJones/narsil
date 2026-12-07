# MCP servers

narsil can use the tools of any [MCP](https://modelcontextprotocol.io) server alongside its own. A
server's tools are offered to every session, subagents and goals included, as
`mcp__<server>__<tool>`: Notion's `notion-search` reaches the agent as `mcp__notion__notion-search`.

A server is either remote, reached at a `url` over Streamable HTTP, or local, a `command` that
narsil starts and talks to over stdio.

A [pack](packs.md) can bring servers too. They are listed here with the pack's name beside them,
and are switched off by disabling the pack rather than the server.

## Notion

```sh
narsil mcp add notion       # Notion's hosted server, https://mcp.notion.com/mcp
narsil mcp login notion     # approve narsil in the browser
narsil mcp tools notion     # what it offers
```

No API key and no Node: the hosted server signs you in with OAuth, and the agent can then search,
read and write in the workspaces you approved. In the TUI: `/mcp`, enter, type `notion`, enter to
add it, and enter again to sign in.

## Gmail

Google's hosted Gmail server, `https://gmailmcp.googleapis.com/mcp/v1`, lets the agent search and
read mail, draft and send, label, archive and trash, and make filters. Google has no way for an app
to register itself, so it needs one thing first: an OAuth client of your own, made once in Google
Cloud.

1. Open [Personal mode onboarding](https://developers.google.com/workspace/guides/configure-mcp-servers#quick-setup)
   in the Google Cloud console and choose the **Desktop app** setup (not the Web application one the
   button picks by default: narsil signs in on `127.0.0.1` at a port it picks, which only a Desktop
   client allows).
2. Pick or create a project, leave **Use this client for an AI-powered agent** ticked, agree to the
   user data policy, and click **Continue**. Google turns on the Gmail API and its MCP service and
   makes the client. A personal-mode client works only for your own account and needs no app
   review.
3. Download the client's JSON (`client_secret_….json`), or copy its ID and secret.

Then:

```sh
narsil mcp add gmail
narsil mcp login gmail --client-file ~/Downloads/client_secret_….json
# or: narsil mcp login gmail --client-id <id> --client-secret <secret>
```

The client is kept with the sign-in in `mcp-auth.json`, so later sign-ins (`narsil mcp login gmail`,
or `l` in `/mcp`) need no flags. Giving a different client drops the old sign-in.

narsil asks for four scopes, the ones Google's guide lists for this server: `gmail.readonly`,
`gmail.compose` (drafts and sending), `gmail.modify` (labels, archive, trash) and
`gmail.settings.basic` (filters). Not `https://mail.google.com/`, which can also delete mail for
good. They are the `scopes` in `[mcp.servers.gmail]`; trim the list there to give it less, and sign
in again. Google gives a refresh token only to a sign-in that asks for offline access, so narsil
asks for it, and you stay signed in.

**Google asks before it acts.** Sending, changing and some reading are approved by you, each time,
through a question the server sends back (MCP form elicitation). narsil puts it to you as an
ordinary approval: what Google says it is about to do, then `y` to allow it once, `a` to let that
tool through from now on (Google remembers this, not narsil), and `n` to refuse. A refusal tells the
agent not to find another way round. These questions are asked whatever the permission mode,
`--auto` included, because they are Google's and not narsil's; with no terminal to ask on, the
answer is no. `narsil mcp add gmail` sets `server_approves`, so in `ask` mode narsil does not ask
first as well: Google decides what needs your say, as its guide to these servers recommends. Its
own judgement lets your drafts, labels and the like through unasked; trashing is asked every time.
Set `server_approves = false` to have narsil ask about every call that is not read-only too. The
`/mcp/v1self` endpoint asks nothing, so do not set it for that one.

## Managing servers

From the shell:

```sh
narsil mcp                                   # list: state, sign-in, how many tools
narsil mcp add <name> <url>                  # a remote server
narsil mcp add <name> -- <command> [args...] # a local one
narsil mcp add notion | gmail                # a server narsil knows needs no url
narsil mcp rm <name>                         # remove it, with its sign-in
narsil mcp enable | disable <name>           # offer its tools again, or stop (keeps config and sign-in)
narsil mcp login | logout <name>             # sign in to a remote server, or forget the sign-in
narsil mcp tools <name>                      # connect, list its tools, refresh what sessions get
```

`add` also takes `--env KEY=VALUE` for a local server, `--header "Name: value"` and
`--bearer-env VAR` for a remote one, and `--tool <tool>` (repeatable) to offer only some of a
server's tools. A name is 1 to 24 letters, digits, `-` or `_`; it becomes part of every tool's name.

`add` tries the server as it adds it, and says what it found: how many tools it offers, that it
asks for sign-in, or why it could not be reached (nothing listening at that address, a host name
that cannot be found, a certificate this machine does not trust, something there that is not an MCP
server, a command that cannot be found). A server that could not be reached is kept as given, for
putting right; `--no-check` adds one without trying it.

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
| `a` | add a server: type `name url`, `name command args…`, or just `notion` or `gmail` |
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
| `scopes` | the OAuth scopes to ask for when signing in; empty means what the server publishes |
| `server_approves` | the server asks you itself before anything that needs it, so narsil does not ask first in `ask` mode (default `false`; `true` for `mcp add gmail`) |

A server has a `url` or a `command`, not both.

## Signing in

A remote server with no `bearer_env` and no `Authorization` header is signed in to with OAuth, the
way the MCP specification lays it out. narsil finds the server's authorization server, registers
itself there, and opens the browser. The approval comes back to a listener on `127.0.0.1`. Nothing
needs setting up in advance, except where the authorization server lets no one register: Google is
one ([Gmail](#gmail)). There, `narsil mcp login <name>` takes a client you made yourself, with
`--client-file <file>` (the JSON the console gives you) or `--client-id` and `--client-secret`.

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
  `n`, with its arguments shown, unless the server is set to `server_approves`. Goals use
  `goal_mode`, as for every tool.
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

A 2026-07-28 server may answer a tool call by asking the user something first
(`input_required`). narsil says it can be asked forms, answers a question that is a choice with a
yes in it (an approval) through its approval prompt, and makes the call again with the answer and
the server's state, up to 8 times. A form asking for anything else, or a request for something
other than a form, fails the call saying so, with nothing done.

## Troubleshooting

`narsil mcp add` tries a server as it adds it, `narsil mcp tools <name>` tries it again, and
`narsil mcp` shows where each one stands. What they say, and what to do about it:

| What it says | What it means | What to do |
|---|---|---|
| nothing is listening at that address | The connection was refused. | Start the server, or put the port right. |
| that host name cannot be found | The name does not resolve. | Check the spelling of the address. |
| its certificate is not one this machine trusts (`invalid peer certificate`) | The server answers over https with a certificate of its own making, as servers on this machine often do. narsil does not accept those. | Use the server's plain `http://` address. |
| something answers there, but not as an MCP server | The address reaches a web server, but not the MCP endpoint. | Put the path right: many servers are at `/mcp`, not `/`. |
| it has no sign-in in the browser (`publishes no OAuth metadata`) | The server wants a token (an API key), not a sign-in. | Add it with `--bearer-env VAR` or `--header "Authorization: Bearer <token>"`. |
| its command cannot be found | A local server's program is not installed, or its path is wrong. | Install it, or give the full path after `--`. |

**A server on this machine needs no `narsil mcp login`.** Signing in is for hosted servers such as
Notion's, which send you to the browser. A server at `127.0.0.1` or `localhost` takes a token or
nothing at all, so an error from `narsil mcp login` for one is about its address or its token, not
about signing in. Obsidian's Local REST API plugin is an example: its MCP server is at
`http://127.0.0.1:27123/mcp` (its `https` port, 27124, has a self-signed certificate), and it takes
the plugin's API key:

```sh
narsil mcp add obsidian http://127.0.0.1:27123/mcp --bearer-env OBSIDIAN_API_KEY
```

The variable is read by the daemon, so it must be set where the daemon runs. A daemon under
systemd does not see your shell's environment: set the variable in the unit, then `narsil restart`.
