# Configuration

## Files you edit

All under `~/.config/narsil/` (`narsil config path` prints the exact locations):

| File | What it is for |
| --- | --- |
| `config.toml` | Backends and models, permissions, goal limits, sudo, shell, voice, notifications. Commented. |
| `SOUL.md` | Who the agent is with you: voice, how it gives feedback, how it exercises judgment. |
| `AGENTS.md` | Standing operating instructions: how to work, what to be careful with, when to save memory. |
| `credentials.toml` | API keys, mode 0600. Environment variables named in `config.toml` take precedence. |
| `packs.toml` | The [packs](packs.md) added, and the commit of each that was trusted. Written by `narsil pack`. |
| `./AGENTS.md` | Per-project instructions, read from the working directory upward. |

`SOUL.md` and `AGENTS.md` are read when a session's context is built, so edits apply to new sessions
and after the next compaction. `config.toml` applies after `narsil restart` or `/reload`;
`narsil setup` restarts a running daemon itself, so what it set up is what is in use, and so does
`/wizard` in the TUI and in the window, which asks the same from inside narsil.

## Models

`/model` lists the models of every configured provider, fetched live. Type to filter, press enter to
select, and use tab to choose what the selection applies to: this session, new sessions
(`[model] default`) or subagents (`[model] subagent`). `/model haiku` opens the list already filtered,
and a full `/model provider/model-id` switches at once. `/provider` lists the providers and
`/provider <name>` one provider's models. The first is chosen when narsil is set up, in
[the window](desktop.md#the-first-opening) or with `narsil setup`; more are added with `narsil setup`.

A session can change model at any time, including to another provider. The transcript records the
change, so the new model knows the earlier turns were not its own, and reasoning signed by the old
model is no longer replayed. A request that fails is still in the transcript; `/resend` asks the
current model for it, and switching model first asks the new one.

In the middle of a turn the change is made at the session's next step: the request in flight
finishes where it was sent, what it asked for is done, and the next request goes to the new model.
Subagents at work on the model the session had change with it, each at its own next step; one that
was given a model of its own keeps it. This is how a goal's model is changed, since a goal is
nearly always in the middle of a turn. `/usage` shows what each model was used for.

From the shell: `narsil sessions model <session or goal id> <provider/model-id>`, or
`narsil run --session <id> --model <provider/model-id> "..."` to change it and say something.

## Permissions and sudo

<p align="center"><img src="img/approval.png" alt="narsil asking before it runs a shell command: allow, always allow in this session, or deny" width="880"></p>

<p align="center"><sub>In <code>ask</code> mode, a command waits for you: <code>y</code> once, <code>a</code> for the rest of the session, <code>n</code> to refuse.</sub></p>

- `[permissions] mode = "ask"` confirms shell commands and file writes in interactive sessions;
  `"auto"` never asks. Goals use `goal_mode`, `"auto"` by default, because nobody is there to answer.
  `allow` lists simple commands that never ask; `deny` lists substrings that are always refused.
- `[privilege] sudo = true` (the default) lets the agent use sudo. `narsil setup` checks that your
  account is in `wheel` and offers to add it. Commands run without a terminal, so sudo can never sit
  waiting for a password: it either works without one or fails at once. Setup offers to install a
  passwordless rule (`/etc/sudoers.d/narsil`) for unattended use; that is a deliberate, separate
  choice, since it gives an unattended agent root.

## Credentials

The agent can read and use credentials: it has to, to push, deploy or call an API. What narsil looks
after is that they are used with care and do not spread.

- **It is told how to handle one when it has one in hand.** When what a tool returned holds a token,
  a key or a password, or a credential store such as `~/.git-credentials` was read, a line is added to
  that result: use it only if the task needs it and only with the service it belongs to, do not
  repeat it, do not write it down. Its standing instructions say the same, and not to go looking.
- **They are masked in what narsil keeps.** A memory entry, a work note or a goal's journal with a
  credential in it is saved with that part masked, and the agent is told to record where the
  credential lives instead of what it is. Memory is plain text that is read into every later session.
- **They are masked in what narsil shows**: tool calls in the TUI, `narsil trace`, and what a
  [phone](phone.md) is sent.

The model is still sent what a tool returned, unmasked, because it may need it. If you would rather a
provider never saw a particular credential, keep it somewhere the agent has no reason to read.
`mask_secrets = false` under `[permissions]` turns the masking off.

Also configured in `config.toml`: [the Obsidian vault](obsidian.md), [MCP servers](mcp.md) (and, outside it, [packs](packs.md)),
[the hosts a session can work on over SSH](ssh.md#hosts), [the way in for a phone](phone.md), [key bindings](tui.md),
[what is logged](observability.md), [limits on goals](continuity.md#goals), and
[llmfit, for questions about local models](local-models.md).
