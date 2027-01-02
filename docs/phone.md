# narsil from a phone

A phone that is paired with narsil can read its sessions, talk in them, stop them, and say yes or no
to what the agent asks. It reaches your machine over your own [Tailscale](https://tailscale.com)
network, so nothing is opened to the internet and nobody else's server is in between.

## Turning it on

Put the app on the phone. It is for Android 8 and later, and for now a preview: open
[narsil.apk](https://github.com/AlexsJones/narsil/raw/android-preview/narsil.apk) on the phone and
allow the browser to install it. A newer one installs over it.

You need Tailscale on this machine and on the phone, signed in to the same tailnet, with MagicDNS and
HTTPS certificates turned on for it.

```sh
narsil phone on       # listen, and have tailscale put it on your tailnet
narsil phone pair     # a QR code for the app to scan
```

| | |
| --- | --- |
| `narsil phone` | Whether phones can connect, and which are paired |
| `narsil phone on` | Turn it on. The first time, tailscale may ask for your password so this account can serve narsil itself; after that it does not. `--no-serve` leaves tailscale alone and prints the command it would have run |
| `narsil phone off` | Turn it off and hang up on any phone connected. Those paired stay paired |
| `narsil phone pair` | Show a QR code. It pairs one phone, once, within five minutes |
| `narsil phone forget <name>` | Cut a phone off at once. It has to be paired again to come back |

It is off until you turn it on. A machine that is asleep cannot be reached.

### From inside narsil

`/phone` does the same in the TUI and in the desktop window, without a terminal beside it:

| | |
|---|---|
| `/phone` | Whether phones can connect, and which are paired |
| `/phone on`, `/phone off` | As `narsil phone on` and `off`, tailscale included |
| `/phone pair` | The QR code, in a window of the TUI or a sheet of the application, with the link under it to paste |
| `/phone forget <phone>` | Forget one, by its name or id |

When tailscale will not serve without `sudo`, the commands it asks for are shown each on a line of
its own, to be copied whole: `c` (or its number, where there are two) in the TUI, a click in the
window.

In the window the sheet has a button for each, and *Forget* beside each phone. The gateway has to be
on before a phone is paired: `/phone pair` says so, and does not turn it on by itself.

## Using it

- **Sessions.** The same ones as on the computer, latest first, with what is at work and what waits
  for you at the top. Hold one to rename or delete it.
- **Talking.** What you send goes to the agent on your computer, which does it there: runs commands,
  edits files, and answers on both. Send more while it works to add to what it is doing, or stop it.
- **Questions.** When it asks before a command, the whole command is shown, with Allow and Deny.
- **New session.** Say what to do and in which folder of the computer. *Keep going until it is done*
  makes it a [goal](goals.md).
- **In a session**, the menu has its plan and subagents, the model, compaction, and its name. Under
  each thing you said are Copy and Retry. Copy puts that text on the clipboard. Retry asks it
  again: if it never got a reply, it is sent as it stands rather than copied into the transcript a
  second time. Retry is not there while the session is working, or while the phone is not connected.

The app is connected while it is open. It does not notify you of anything when it is not.

### The first time, tailscale asks who you are

`tailscale serve` is refused to an account that is not tailscale's *operator*. The first time that
happens, narsil makes this account the operator (`tailscale set --operator=<you>`), which needs an
administrator once: without a word where `sudo` asks for no password, else by the system's password
dialog, else, for `narsil phone on` in a terminal, by `sudo` there. After that nothing is asked.
Cancel it, or have no way to be asked (over ssh, say), and narsil shows the one command to run.

### Seeing that a phone is there

While a phone is connected, narsil says so where you are working, within a few seconds of it coming,
going or moving:

- **In the window**, its name is beside the daemon's light at the foot of the sidebar (click it for
  `/phone`), and a small phone marks the session it is in, in the sidebar and among the tabs.
- **In the TUI**, the status line says `▯ <name>`, or `▯ <name> is here` when it is in the session on
  screen, and the tab of that session carries the `▯`.

The session a phone is in is the one it last opened or spoke in.

## What keeps others out

- narsil listens on `127.0.0.1` only. `tailscale serve` puts that on your tailnet, encrypted.
- Being on the tailnet is not enough. Each phone is given a token of its own when it is paired, and
  narsil keeps only the token's hash, in `phones.json` beside its database, readable only by you.
- What is shaped like a secret is masked in what a phone is sent, as it is in the TUI
  (`mask_secrets`).

**A paired phone can have the agent do whatever the agent can do here**, shell commands included. So
pair only your own, and forget one that is lost. What a phone cannot do is take the asking away or
change how narsil is set up. These are refused, and have to be done at the computer:

- answering "always" to a question, or setting a session to go ahead without asking
- running a shell command of its own, outside the agent
- changing the configuration, MCP servers, SSH hosts or the default model, or moving a session
- pairing or forgetting phones, or stopping the daemon

A goal started from a phone works unattended, as any goal does (`goal_mode` under `[permissions]`).

## The protocol

For whoever writes another app. The one above is in [`android/`](../android). It is the protocol of narsil's own socket
([`src/proto.rs`](../src/proto.rs)) over a WebSocket: one JSON object to a text message.

### Pairing and connecting

The QR code holds `narsil://pair?host=<host>&port=<port>&code=<code>`. Connect to
`wss://<host>:<port>/` and say who is connecting, within ten seconds:

```json
{ "protocol": 1, "code": "<from the QR code>", "name": "Alex's iPhone" }
```

```json
{ "ok": true, "protocol": 1, "version": "0.30.0", "computer": "alex-mac",
  "phone": { "id": "k3v9…", "name": "Alex's iPhone" }, "token": "<keep this>" }
```

The token is said this once. Keep it in the Keychain, and connect with it from then on:

```json
{ "protocol": 1, "token": "<token>" }
```

A refusal is `{"ok": false, "why": …, "error": …}`, and then the connection is closed:

| `why` | |
| --- | --- |
| `unpaired` | The token is not known: the phone was forgotten. Pair again |
| `code` | The code was used, replaced by another, or is over five minutes old |
| `protocol` | The app and narsil are too far apart in version. `protocol` says which narsil speaks |
| `hello` | The first message was not one of these |
| `trouble` | narsil could not look: `error` says why. Try again |

`protocol` is raised only for a change that would break an app in use. New commands, events and
fields are added without that, so ignore the ones you do not know.

### Asking and being told

Each request has an `id` of the app's choosing, and its answer has the same one:

```json
{ "id": 7, "cmd": { "op": "session_list" } }
{ "reply": { "id": 7, "ok": true, "data": [ … ], "error": "" } }
```

What happens meanwhile is pushed, with no request:

```json
{ "push": { "root": "<session>", "session": "<session or subagent>", "agent": null,
            "event": { "type": "text_delta", "text": "Looking" } } }
```

| `op` | with | |
| --- | --- | --- |
| `ping`, `status` | | The version; what is at work |
| `session_list` | `limit` | Sessions, latest first, with whether each is `running` and how many questions are `asking` |
| `session_search` | `query` | Sessions in which every word was said |
| `session_create` | `cwd`, `title`, `model` | A new session in a directory of the computer |
| `session_read` | `id`, `after`, `before`, `limit` | The session and a part of its messages |
| `session_rename`, `session_delete` | `id`, `title`; `id` | Delete is refused while the session is at work |
| `attach` | `id` | Be pushed this session's events. One at a time |
| `send` | `session`, `text`, `pictures` | Say something. `pictures` is `[{ "name", "data" }]`, `data` in base64 |
| `interrupt`, `resume`, `compact` | `session` | |
| `resend` | `session`, `text` | Ask a prompt again. Empty `text` is the last one that got no reply; otherwise that text, and not a second copy when it is the one still waiting. The answer is `{ "resent": "…" }` |
| `approvals` | | Every question that waits, in every session |
| `approve` | `id`, `decision` | `allow` or `deny` |
| `models`, `set_model` | `session`, `model` | |
| `goal_add`, `goal_action` | `objective`, `cwd`, `model`; `id`, `action` | `pause`, `resume`, `cancel`, `limit 30m` |

Three events come from every session, attached to or not: `approval`, `approval_done` and
`run_state`. The rest come from the one attached to.

### Coming back

A phone is away more than it is not. To carry on without reading everything again:

1. `attach` to the session.
2. `session_read` with `after` set to the id of the last `message` the app has.
3. Drop any message pushed in between that the answer also holds: they have the same id.

To open a long session, `session_read` with a `limit`, and read earlier parts with `before`. `more`
says whether there are any. A part may begin between a tool call and its result.

A message may be up to 24 MB. narsil pings every 25 seconds and hangs up on a phone that has not
answered in 75.
