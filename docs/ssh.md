# Another machine over SSH

narsil can work on a machine it is not installed on. `/ssh` moves a session to a host, and from then
on the session's shell and file tools act there: commands run on the host, files are read and
written on the host, and paths are the host's paths. narsil itself stays where it is. It reaches the
host with your own `ssh`, one command at a time, and the host runs each with its own `sh`.

Nothing is copied to the host and nothing is left on it. All it needs is an SSH server and a POSIX
shell.

```sh
narsil ssh add devbox alex@10.0.0.5 --dir /srv/app   # keep a host
narsil ssh test devbox                               # reach it, and see what is there
narsil --ssh devbox                                  # open the TUI at work on it
```

In the TUI, `/ssh` lists the hosts, and enter moves the session on screen to the one selected.

<p align="center"><img src="img/ssh.png" alt="The /ssh window: this machine, and the hosts forge and kiln with their addresses and directories; the session has been moved to forge, whose name is in the header beside narsil's, on the frame of the input and in the status line" width="880"></p>

<p align="center"><sub><code>/ssh</code> with a session moved to the host <code>forge</code>. A stand-in for a real host: <a href="development.md#screenshots">how it is made</a>.</sub></p>

## What runs where

| On the host | On your machine |
| --- | --- |
| `bash`: every command the agent runs | The model calls, and their keys |
| `read_file`, `write_file`, `edit_file`, `list_dir` | The journal of every step, traces and usage |
| `glob`, `grep` | Memory and the work plan |
| `change_directory` | Goals, subagents, MCP servers, `web_fetch` |
| The project's `AGENTS.md`, read from the directory up | `SOUL.md`, your own `AGENTS.md`, packs, the Obsidian vault |

So everything narsil is for still holds on a machine you cannot or would rather not install it on.
Close the terminal, kill the daemon, reboot your laptop: the session picks up where it was, on the
host. A goal works there unattended. Subagents work there in parallel.

A session's working directory says where it is. On a host it is written the way scp writes it,
`devbox:/srv/app`, and that is what memory and the work plan are filed under. A later session on the
same host and directory finds the project's memory and its plan; a directory of the same path on
your own machine is a different project.

## Seeing it

A session at work on another machine is marked `⇄`, in orange, in four places:

- the header, beside narsil's own name: `⇄ ssh devbox`, and the working directory as `devbox:/srv/app`;
- the status line;
- the frame of the input, which says `⇄ on devbox, over ssh`;
- anything you are asked to approve, which says which machine it would run on.

<p align="center"><img src="img/ssh-approval.png" alt="A session on the host forge asking to run the tests: the question begins with the line 'on forge, over ssh', and the header and status line carry the host's name" width="880"></p>

The move itself is a line in the conversation, so the transcript shows which steps happened where,
and the agent's instructions are rebuilt for the new place: it is told it is on the host, what the
host is, and not to open its own `ssh` to it.

## Moving a session

| | |
| --- | --- |
| `/ssh` | The window: this machine and the hosts, with `⇄` on the one the session is on |
| `/ssh devbox` | Move this session to `devbox`, into the directory the host is given, or its home |
| `/ssh devbox /srv/api` | The same, into `/srv/api` |
| `/ssh off` | Come back to this machine, to the directory the session left |
| `/cd <dir>` | Move within the machine the session is on |

`! <command>` runs a shell command of your own on the host the session is on, as it does on this
machine: see [Your own shell commands](tui.md#your-own-shell-commands).

In the window: enter works on the host selected (or comes back, on `this machine`), `t` reaches a
host and says what is there without moving, `a` adds a host, `e` changes one, `x` twice removes one,
and `?` opens a page that says what this page says, shorter.

A session moves between turns, not while it is working. With no session yet, the next one starts on
the host. A new tab starts where the tab in front is working.

Only you move a session between machines. The agent can change directory on the machine it is on,
and is refused a path on any other.

From a shell:

```sh
narsil --ssh devbox                                   # the TUI, at work on devbox
narsil --ssh devbox:/srv/api                          # in a directory of your choosing
narsil run --ssh devbox "why is the disk full?"       # one prompt, no TUI
narsil goal add --ssh devbox "get the test suite passing"   # unattended
```

## Hosts

A host is a name and, if ssh does not already know the name, where to find it:

```sh
narsil ssh add devbox alex@10.0.0.5:2222 --dir /srv/app
narsil ssh add build --identity ~/.ssh/build_ed25519 -o ProxyJump=bastion
narsil ssh list
narsil ssh rm build
```

In the `/ssh` window a host is typed on one line, `name [user@]address[:port] [directory]`. They are
kept in `config.toml`:

```toml
[ssh.hosts.devbox]
host = "10.0.0.5"          # empty: the name itself, looked up by ssh
user = "alex"
port = 2222                # 0: ssh's own
identity = ""              # a private key file; empty: the agent's keys and ssh's defaults
dir = "/srv/app"           # where a session starts there; empty: the home directory
options = []               # extra -o options, such as "ProxyJump=bastion"
```

Every `Host` in `~/.ssh/config` is listed too and can be used as it is, with whatever that file
says about it: `/ssh staging` needs nothing added here. A name narsil has no host for is handed to
ssh unchanged, so `user@host` works as well.

`[ssh]` itself has three settings: `program` (the ssh to run), `connect_timeout_secs` (10), and
`keep_alive_secs` (600), how long an idle connection is kept for the next call. One connection to a
host carries every call, so a call costs a round trip and not a handshake.

## Signing in

narsil runs `ssh` with no terminal, so there is nobody for it to ask. It will not type a password or
a key's passphrase, and a question from ssh is a failure at once, not a hang.

- **Use a key.** One your ssh agent holds, or a file named as the host's `identity`.
- **The agent is your terminal's.** The daemon may have been started by systemd, outside any login,
  and then knows of no agent. The TUI and the `narsil` commands tell it which agent their own
  terminal has each time they ask for a host, and it uses that one from then on.
- **Accept the host's key once.** A host ssh has never seen is refused. Connect to it from a
  terminal first (`ssh devbox`), or give the host the option `StrictHostKeyChecking=accept-new` if
  that is what you want.

`narsil ssh test devbox` reaches a host the way a session would and says what answered, or why
nothing did.

## What the host needs

An SSH server, and a login shell that can run `sh -c '…'`: any POSIX shell, zsh or fish. Beyond
that narsil uses what it finds:

| If the host has | then |
| --- | --- |
| `bash` | the agent's commands run in it; otherwise in `sh` |
| `rg` (ripgrep) | `grep` uses it: the same patterns as on your machine, and `.gitignore` is followed. Otherwise the host's `grep -E`, and the agent is told the difference |
| `git` | `glob` lists what git would in a repository, so ignored files are left out |
| `setsid` | a command that is stopped is stopped with everything it started |

`narsil ssh test` and the `/ssh` window's `t` say when bash, git or ripgrep is missing.

## How a call is made

Each tool call is one `ssh` to the host. A file is read with `cat` and written through a file beside
it, so a connection that drops half-way leaves the file as it was; what arrives is counted against
what was sent. A command runs with no terminal and nothing to read, as it does on your machine, in
the session's directory.

When a command runs past its time, or you interrupt the session, it is stopped on the host and not
only here: narsil closes the line the far end is listening to, and the host's own shell kills the
command. If the daemon itself dies, the same line closes and the same thing happens.

A command left running in the background has to send its output somewhere
(`nohup cmd >log 2>&1 &`), or the call waits for it, as `ssh` does. The agent is told this.

## Permissions

`ask` and `auto`, the allow list, the deny list and `[privilege] sudo` apply on a host exactly as
they do here. A question about a call on a host begins with the host's name. `sudo` on a host needs
to work without a password (`sudo -n`), since there is no terminal to type one in.

## What is different on a host

- **A project is the directory.** On your machine a project is the enclosing git repository. On a
  host it is the directory the session is in, so memory and work saved in `devbox:/srv/app` are not
  seen from `devbox:/srv/app/api`. Start sessions for one project in the same directory.
- **The file explorer** (`/files`) shows the files the tools touched on the host, not the whole
  directory, and its title carries the host's name.
- **`/cd` does not complete** directory names on a host.
- **The Obsidian vault and `/kubeconfig`** are your machine's. A path on a host is never taken for
  part of the vault, and the agent's `kubectl` on a host uses the host's own kubeconfig.
- **`[shell] env`** is for the shell on your machine and is not sent to a host.
- **A login shell of csh or tcsh** is not supported.

## When it does not work

| It says | Why | What to do |
| --- | --- | --- |
| `could not reach devbox over ssh: … Permission denied` | No key the host accepts was offered. | Add the key to your agent (`ssh-add`), or name it as the host's `identity`. |
| `… Host key verification failed` | ssh has not seen this host before, or its key changed. | `ssh devbox` once from a terminal. |
| `… Could not resolve hostname` | The name is not a host of `config.toml`, of `~/.ssh/config`, or of the network. | `narsil ssh add <name> <address>`. |
| `… Connection timed out` | The host is away, or behind something. | Raise `connect_timeout_secs`, or add `ProxyJump=…` to its options. |
| `[exit code 255]` on a command | ssh lost the connection, or never made it; the command may not have run. | The agent is told so, and looks before repeating it. |
| A session's context says the host could not be reached | It was away when the session's instructions were built. | Nothing: calls work again when the host is back. `/compact` rebuilds the instructions. |
