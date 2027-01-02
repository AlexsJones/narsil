# The terminal UI

The screen is the conversation, with two panels that pop in and out beside it: the goal and its work
on the right, the file explorer on the left.

<p align="center"><img src="img/overview.png" alt="narsil at work: the file explorer, the conversation, and the objective with its plan and two subagents" width="880"></p>

<p align="center"><sub>A request being worked on. Left, the files it has made (+), changed (~) and read (○). Right, the plan: one item done, two held by subagents.</sub></p>

The same sessions, with the same commands, are in a window with `narsil ui`: see [the desktop
application](desktop.md). What is started in one can be carried on in the other.

## Keys

Every key in this table can be changed: see [Changing the keys](#changing-the-keys).

| Key | What it does | Name in `[keys]` |
| --- | --- | --- |
| tab | complete a slash command being typed; otherwise pop the goal and work panel in and out | `panel` |
| shift+tab | pop the file explorer in and out | `files` |
| esc | clear what is typed in the input; with nothing typed, interrupt the agent (pauses the goal, in a goal's session), or from a subagent go back to its parent | `interrupt` |
| ctrl+t | new tab, with a fresh session | `new_tab` |
| alt+w | close this tab (its work carries on) | `close_tab` |
| alt+right / alt+left | next tab / previous tab | `next_tab` / `prev_tab` |
| ctrl+g then 1…9 | go to that tab; after ctrl+g, left/right, `t` and `w` also move between, open and close tabs | `goto_tab` |
| f1, alt+k | the list of key bindings as they are bound now | `keys` |
| pgup / pgdn | scroll the conversation | `scroll_up` / `scroll_down` |
| ctrl+o | expand or fold tool output | `expand_tools` |
| alt+t | show or hide the model's thinking | `thinking` |
| f2 | voice input | `voice` |
| alt+v, ctrl+v | paste a copied image as a chip. A terminal paste is text and never carries the picture; ctrl+v only reaches narsil where the terminal hands that key over | `paste_image` |
| / | bring up the super bar of commands: in an empty input, and pressed twice it types itself | `super_bar` |
| ctrl+d | quit; the daemon and any running work continue | `quit` |

Scrolled back to read, the page holds still while the agent goes on writing: what arrives is added
out of sight below, and the mark at the foot (`↓ 40 more`) counts how far off the end now is.
Scroll back down to the end and the conversation follows it again.

Fixed, for typing: enter sends (while the agent works, the message is queued for its next step);
alt+enter or ctrl+j is a new line; up and down walk through what you sent before; ctrl+a, ctrl+e,
ctrl+w, ctrl+u and ctrl+k edit the line as a shell does; ctrl+c clears the input, then interrupts,
then quits; esc clears the input too, and interrupts only once it is empty.

A paste of more than one line is shown as `[pasted N lines]` rather than filling the input. Hover
that, or anywhere in the input, and a box shows the top of what was pasted. Enter still sends the
whole paste. One line is typed in as it is. A copied picture is not a paste: the terminal never
hands over the pixels. See [Files and images](#files-and-images).

### Changing the keys

Add a `[keys]` section to `~/.config/narsil/config.toml` with the names from the table. Only what you
list changes; everything else keeps its default.

```toml
[keys]
files = "f3"                 # the explorer on f3 instead of shift+tab
new_tab = "ctrl+n"
keys = "f1 alt+k f9"         # several keys for one action, separated by spaces
goto_tab_with = "alt"        # alt+1…9 go straight to a tab, where your terminal passes them on
```

A binding is modifiers (`ctrl`, `alt`, `shift`) and a key, joined by `+`: a letter or digit, or
`enter`, `esc`, `tab`, `space`, `up`, `down`, `left`, `right`, `pageup`, `pagedown`, `home`, `end`,
`backspace`, `delete`, `insert`, `f1` to `f12`. `/reload` does not re-read keys: they are read when
the TUI starts. A binding that cannot be read keeps its default and is reported when the TUI opens,
as is a key bound to two actions. The keys window (`f1`, or `/keys`) always shows what is in force.

<p align="center"><img src="img/keys.png" alt="The keys window: each key, what it does, and its name in the configuration" width="880"></p>

<p align="center"><sub>The keys window, with the name each binding has in <code>[keys]</code>.</sub></p>

Going to a tab by number takes two keystrokes because terminals keep the one-stroke versions for
themselves: Ptyxis, GNOME Terminal and Ghostty all use alt+1…9 for their own tabs.

The two panels share the window with the conversation: both show side by side from 80 columns up,
taking more as the window widens. In a narrower window the one you asked for last stays.

## Tabs

Each tab is a session of its own with its own connection to the daemon, and they all work at once.
The tab bar is always at the top while the mouse is on (`mouse` under `[tui]`, the default): click a
tab to go to it, or the `+` after the last one to open a new tab. Right-click a tab to close it: a
window asks first (`y`, enter or its close button closes; any other key, its keep button or a click
outside keeps the tab). With the mouse off the bar appears with
the second tab. A tab shows a spinner while it works, `!` when it is waiting
for an approval, and `•` when it has finished since you last looked. Plain `narsil` opens a new
session; `narsil resume <id>` (printed for every tab when you leave) reopens one with its history.

## The goal and work panel

On the right, whenever there is room for it; `tab` (or `/panel`) pops it out and back in.

- **The objective.** A goal, with its status and turn. Or, with no goal set, the last thing you asked
  for that narsil acted on: `▶` while it works on it, ticked and struck through when it is done,
  and replaced when you ask for the next thing. A question that is simply answered sets no objective
  and leaves the last one standing.
- **The work**, when it has been laid out as a plan: the graph of items (✓ done and struck through,
  ▶ in progress, ○ ready, · blocked, ? waiting on you) with the subagents holding each one. A plan
  made for something asked in passing hangs under the request, and then stands for it. Plans that
  are finished leave the panel when you ask for the next thing; they stay on record.
- **Subagents** holding no item, and recorded milestones.
- **Activity**, at its foot: the calls narsil makes, by channel (the model, files, the shell, the
  vault and MCP servers), from every session and goal, not only this one. On top, a band of bars per
  channel bounces with what is going on: the centre bar is the second just gone and the bars either
  side the seconds before, so a burst ripples outward and falls back under its peak caps, over a
  slow wave that keeps it moving when nothing happens. A channel with a call in progress has its name
  lit. Below, when there is room, a strip per channel counts the calls in each of the last minutes
  (up to an hour, as many as fit), in blocks from `░` to `█` against that channel's busiest minute.

<p align="center"><img src="img/activity.png" alt="The work panel with two subagents working and the activity meter under it: bars bouncing per channel and a strip of the last minutes for each" width="880"></p>

Work is grouped into objective trees, one per top-level item: each is headed by the goal's objective
it serves, or its own title when it has none, and the focused tree is expanded to show the whole of
it. The other trees collapse to a one-line summary of their progress. With the keyboard in it, left
and right move between objectives, and up and down move through the focused tree while the
conversation follows, jumping to where each item was last touched; enter opens a subagent, or on a
goal's root row switches to that goal's session; esc returns to the end of the conversation. `x`
hides the focused objective from the panel without dropping any work, and a `+N hidden · enter
restores` row at the foot brings them back. A session's panel holds what is unfinished here and what
that session itself worked on. `/cleargoal` still empties it, dropping the unfinished work.

## The file explorer

On the left, `shift+tab`. It is for keeping an eye on what narsil is doing to a directory: the folder
this session works in, as a tree, opened wherever narsil has been.

| Mark | Meaning |
| --- | --- |
| `▶` | being read or written this moment |
| `+` | made by narsil in this session |
| `~` | changed by narsil; dimmer, changed on disk during the session by something else, such as a command it ran |
| `○` | read |

A folder that is shut still shows the mark of what happened inside it. What git ignores (build
output, dependencies) is left out, except where narsil went. Files it touched outside this directory
are listed at the bottom, in grey, under ELSEWHERE. The tree follows `/cd`.

With the keyboard in it, up and down move, enter (or right) opens and shuts a folder, left goes up.
Enter on a file opens a window on **what narsil has done to that file**: each read, edit and write,
latest first, with what an edit took out and put in. Below that is the whole file, to be read top to
bottom: a line added since the last commit has a `+` and is green, one taken out has a `-` and is
red, whoever changed it. Credentials are masked. Of a file over 2 MB only the start is shown, or what
changed in it. From there enter goes to that step in the conversation, and esc closes the window.

To scroll a file, a note, `/logs`, `/stats` or `/usage`: the mouse wheel, up and down (or `j`
and `k`), pgup and pgdn (or ctrl+b and ctrl+f), ctrl+u and ctrl+d for half a page, `gg` for the top
and `G` for the end.

With an Obsidian vault connected, the pane splits: the tree above, the vault's notes below. `tab`
moves the keyboard between the two halves, and `shift+up` / `shift+down` go straight to one or the
other. In the lower half, up and down move through the notes, enter (or right) opens one in a
read-only window (esc closes it), and left goes back to the tree. Press `/` to
search the notes: type to filter, backspace to widen, enter to open the one selected, and esc to
clear the search. Parts of the vault closed to narsil are left out of the list.

<p align="center"><img src="img/file-history.png" alt="What narsil did to one file: each read and edit with what was taken out and put in, and the change not yet committed" width="880"></p>

<p align="center"><sub>Enter on a file: every read and edit narsil made to it, latest first, and what stands uncommitted.</sub></p>

## Tokens

When a request is done, a line under it says what it used: the calls to the model, the tokens in
(and how much of that was read from cache), the tokens out, and how long it took. The status bar
keeps the running total for the session and its subagents, as `↑in ↓out`. `/usage` opens the whole
account: by request, by model, and what a call carries now. A `~` marks a figure that is partly
narsil's estimate. [Observability](observability.md#tokens) says how the figures are arrived at.

<p align="center"><img src="img/usage.png" alt="The usage window: tokens for the session and its subagents, what a call carries, and each request" width="880"></p>

<p align="center"><sub><code>/usage</code>. Behind it, the line under each request saying what it used; bottom right, the running total.</sub></p>

## Themes

`/theme` opens the list of colour themes. Moving over one puts it in force, so the whole screen shows
what it would be; enter keeps it, esc goes back to the one you had. The choice is saved as `theme`
under `[tui]` in `config.toml`, and `/theme gruvbox` sets one directly.

<p align="center"><img src="img/themes.png" alt="The theme picker, with a row of colours for each theme" width="880"></p>

<p align="center"><sub><code>/theme</code>: each theme with its colours. The one under the cursor is in force as you move.</sub></p>

| Theme | |
| --- | --- |
| `terminal` | your terminal's own colours (the default) |
| `gruvbox`, `gruvbox-light` | warm and low in contrast, on dark or on cream |
| `solarized`, `solarized-light` | the measured sixteen, on deep teal or on paper |
| `dracula` | purple and pink, on slate |
| `nord` | arctic blues |
| `tokyo-night` | neon on midnight blue |
| `catppuccin` | soft pastels, on mocha |
| `monokai` | loud and bright, on olive black |
| `one-dark` | even and familiar, on charcoal |
| `amber`, `phosphor` | an amber monitor and a green phosphor terminal |

A theme sets what everything stands on as well as the colours, so it looks the same whatever the
terminal's own palette is. On a terminal without 24-bit colour the nearest of 256 colours are used.

## Copying out of the conversation

Drag over the conversation to select any part of it: press, pull, let go, and what was lit is on
the clipboard. The selection stays inside the conversation, so the side panel is never part of it,
and it copies the text as it was written and not as the window laid it out: a line the window
wrapped comes back as one line, a long path it had to break comes back whole, and the marks and
indents in front of a line (the `›` of a message, the indent of a code block) are left behind.
Pull past the top or the bottom and the page follows. A double click takes the word under the
pointer, a path or an address without the brackets and full stops around it, and a triple click
the whole line. What was copied stays lit until the next click or key; Esc lets go of it, and so
does the interrupt key, which then does nothing else.

Under each prompt you sent are `[copy]` and `[retry]`. `[copy]` copies that prompt. `[retry]` asks
again: if it never got a reply, it is sent as it stands, images included, rather than copied into
the transcript a second time. `/resend` does the same for the last prompt that got no reply.

Each fenced code block in a reply from the model has a `[Copy]` tag at the end of its header line,
after the language name. Click the tag to copy the block's text to the clipboard exactly as the model
wrote it, without the wrapping the window applies.

Every other entry in the conversation can be copied too: a click on a message's mark — the `›` of
your own messages, the `●` or `○` of a tool call, the `·` of a note, the first two columns of the
entry's first line — copies that whole entry, unwrapped, to the clipboard. A tool call copies its
name and input followed by its full output, even when the screen shows only the first five lines of
it; what the screen masks (credentials) stays masked in the copy. A call still running offers
nothing to copy, and a `!` command is the same until it has ended, when the copy is the command
and its full output. Entries with nothing to say (dividers) have no mark to click.

The copy is sent through the terminal as an OSC 52
sequence, so it works the same on macOS and Linux, and over SSH. It needs a terminal that accepts
OSC 52 clipboard writes, and the mouse on (`mouse` under `[tui]`, the default). Only marks on
screen can be clicked, and clicks are ignored while a window is open. narsil confirms each copy in the
status line. A selection can be made in the conversation only, and not in a window over it. To
select anything else, or to select the terminal's own way, hold shift while dragging: the terminal
then takes the drag, not narsil (it selects whole screen rows, side panel included).

## Kubernetes

`/kubenodes` opens a window on the cluster the kubeconfig in the environment points at, read the way
kubectl reads it (kube-rs), so nothing else needs to be installed. (It was `/k8snodes`, and still
answers to that.) It answers the question before
running work on GPUs: how big the cluster is, how many nodes are ready, and what accelerators are
attached to them — `nvidia.com/gpu`, `cloud.google.com/gpu`, or whatever the cluster counts.

Each node is a box: its name on the frame, ready, cordoned or down with its CPUs, memory, pods
against its limit and taints in the head, then its load, then a row of cells per kind of
accelerator. A node that is not ready is drawn whole in yellow, so a broken box is caught before
its work is.

**GPUs are drawn by how busy they are.** Every GPU is a block two columns wide, so a node's GPUs
can be counted at a glance: solid (`██`) where a pod holds it, shaded (`░░`) where it is free. Where
the node runs NVIDIA's DCGM exporter (the GPU operator installs it), each block is coloured by how
busy its GPU is: grey idle, cyan under 30%, green under 60%, amber under 90%, red above. A grey solid
block is a GPU a pod holds but leaves idle, the GPU you are paying for and not using. A legend under
the summary reads them. The exporter is read through the API server's pod proxy, so it needs nothing
kubectl does not, given the `pods/proxy` permission. Without it the blocks still show held and free,
and the box says GPU load is not available.

The load line shows CPU and memory in use against what the node can allocate when the cluster runs
a metrics server, and what the pods have asked for when it does not. The summary over the boxes
sums the cluster: nodes, ready and cordoned ones, GPUs in use and free, how busy they are, CPU and
memory load, and pods waiting for a node, with how many accelerators they ask for. The window reads
the cluster again every five seconds while it is open; `r` reads it at once.

The arrows walk the boxes (left and right across a row, up and down between rows), and enter or a
second click opens one. `/` searches the nodes: by name, by label (a GPU product, an instance type),
or by the pods on them, so typing a workload's name shows which nodes it is running on. `p` opens
the pods waiting for a node, each with the scheduler's reason (`0/2 nodes are available: 2
Insufficient nvidia.com/gpu`).

An opened node lists how loaded it is (CPU, memory and pods against what it can take, each kind of
accelerator held), its GPUs one a row (how busy, memory, temperature, power, the last XID error and
the pod it is given to), what the machine is (GPU product, count, family and memory, MIG strategy,
driver, kubelet, container runtime, OS, kernel, address, zone, age, allocatable, taints with their
effects), its recent warnings and those of its pods, and then its pods as a table: namespace, name,
status as kubectl prints it (CrashLoopBackOff, OOMKilled, Terminating, Unschedulable), ready
containers, restarts, CPU and memory used against asked, accelerators with how busy theirs are, and
age. A pod in trouble is drawn yellow; one that has finished is dimmed and no longer counts toward
what the node holds. The arrows move a cursor over the pods; up from the first reads back up the
page to the node. `/` searches them by namespace, name, status or owner, bringing the pods into
view, and a node search that found the node through its pods carries over; `s` changes
what they are sorted by (CPU, memory, accelerators, restarts, age, name, namespace), `S` turns the
order round, and `o` groups them under what owns them (a Deployment, a LeaderWorkerSet, a Job). `y`
copies `kubectl describe node`.

Enter opens a pod: its node, owner, QoS class, what it asks for and uses, the GPUs it holds and how
busy each is, why it is waiting if it is, each container's image, state, restarts, requests, limits
and how it last ended, its warnings, and the last 200 lines of its logs, read again as the window
refreshes. `c` moves to the next container's logs, `l` reads them again, `y` copies `kubectl
describe pod` and `Y` copies `kubectl logs -f` for the container. Esc lets go of a search first,
then goes back a page, and closes the window from the boxes.

Every source past the node list may be missing — no metrics server, no DCGM exporter, no permission
to list pods or events, a pod with no logs yet — and the window says which, where it would have
shown it, rather than showing nothing.

**The cluster strip.** With a kubeconfig in the environment, the side panel carries the cluster in
a few lines under the work: how many GPUs are held and how busy they are, pods waiting, and a node a
line with its GPUs as the same coloured cells, so a cluster going hot or idle is seen without
asking. It reads the cluster every fifteen seconds, and only while it is on screen. A click on it
opens the window, already read. `[tui] cluster` in the config sets it: `"auto"` (the default) shows
it when there is a kubeconfig, `"on"` always, `"off"` never.

<p align="center"><img src="img/kubenodes.png" alt="The Kubernetes nodes window: a summary line over node boxes, each with its name, ready state, CPUs, memory, taints and a row of blocks per accelerator kind, one node drawn yellow as not ready" width="880"></p>

<p align="center"><sub><code>/kubenodes</code>: the cluster behind kubeconfig, a node a box; the yellow one is not ready.</sub></p>

Kubernetes sits behind the `k8s` cargo feature, on by default. A build with
`--no-default-features` keeps the window and says the build lacks it, so the key bindings stay the
same either way.

### Choosing the cluster

`/kubeconfig` chooses which kubeconfig context the window and the side panel's strip read the
cluster through. On its own it opens a window listing the contexts, each with the address of
the cluster it leads to and the kubeconfig file it is in, the one in force marked `●`: up and
down move, enter (or a click on the row the cursor is on) chooses, esc closes. Pick a kind
cluster, look at its nodes with `/kubenodes`, and pick another to go back.
`/kubeconfig <context>` chooses one by name, and picking `/kubeconfig` on the super bar opens
the same window.

- The contexts of the kubeconfig kubectl would read (`KUBECONFIG`, or `~/.kube/config`) are offered
  by name: `kind-dev`.
- The contexts of other kubeconfig files kept in `~/.kube` are offered as `context@file`:
  `kind-dev@kind` for one in `~/.kube/kind`, as `kind export kubeconfig --kubeconfig ~/.kube/kind`
  writes. A file anywhere else is given by its path, `kind-dev@~/clusters/kind.yaml`, and a file
  on its own (`/kubeconfig ~/clusters/kind.yaml`) means the context that file is on.
- `auto` goes back to whatever context the kubeconfig itself is on, as kubectl does.

Copies kept of a kubeconfig (`config.bak`, `config.before-…`, `config~`) are not offered; one can
still be chosen by naming it.

The choice is narsil's own. It holds for every tab, is kept in `config.toml` (`kube_context` under
`[tui]`) for the next time, and never changes the kubeconfig: `kubectl` in your shell goes on
using the context it was on.

So does `kubectl` in the agent's shell, unless you set `kube_agent = true` under `[tui]` (or switch
it on in `/config`). Then the agent follows the choice: every command it runs is given a
`KUBECONFIG` that is a copy of the kubeconfig the chosen context is in, with that context as the
current one, so `kubectl`, `helm` and whatever else reads `KUBECONFIG` are on the cluster you are
looking at. The copy is narsil's, kept beside its socket and readable only by you, and is made
afresh when the kubeconfig it comes from changes. With `auto` chosen, or a `KUBECONFIG` of your
own under `[shell] env`, the agent's shell is left as it was.

## Your own shell commands

Start a line with `!` and it is a shell command of your own, not a message: `! ls`, `!git status`.
It runs where the session is working, in its directory: on this machine, or, with the session on
[another machine](ssh.md), on that host over ssh.

The input says so as soon as `!` is typed, so that a command is never sent as a message or a
message run as a command: the frame turns green and reads `! shell command · enter runs it here, in
~/project`, the `!` itself is lit, and the super bar's tab becomes `››› shell`, its chevrons
marching. On a host the frame and the tab are the host's orange and name it: `enter runs it on
forge, over ssh`.

<p align="center"><img src="img/shell.png" alt="A session on the host forge: an earlier ! command and what it printed in the transcript, marked with the host's name, and another being typed, with the frame of the input saying it will run on forge over ssh and the tab reading shell forge" width="880"></p>

What it prints is shown under it, and the agent finds it in front of it when you next ask
something, so "why does that fail?" needs no pasting. One run while the agent is at work is shown to
you alone, and says so. It is your command: nothing is asked before it runs, and the deny list and
`[privilege] sudo`, which hold the agent back, do not apply. `esc` (or ctrl+c) stops one that is
running, on the host as well as here. It has no terminal, so a command that asks for something
gets no answer.

## Files and images

Drag a file from your file manager onto the terminal and it goes into the input. A terminal has no
drop of its own: it pastes the path of what was dropped, and narsil reads a paste that is nothing
but paths to things that exist as a drop.

A copied picture is not a paste either. A terminal only ever pastes text, so the pixels never
arrive that way, and the terminal's own paste (often ctrl+v, or ctrl+shift+v) stays a text paste.
alt+v reads the image clipboard and chips it as `[image]`; ctrl+v does the same where the terminal
hands that key over, which is usual on macOS and not on Ghostty, Ptyxis or GNOME Terminal. Hover
shows the path. Enter sends `[image: path]`, the same mark a dropped file uses, and the same rules
below apply. There is no picture in the terminal, only the chip. Nothing copied, a picture that is
not a PNG, JPEG, GIF or WebP, or a clipboard that does not answer, is said and nothing is inserted.
Rebind it as `paste_image`.

- **An image** (PNG, JPEG, GIF or WebP, told by its contents and not its name) becomes a mark:
  `[image: ~/Pictures/shot.png]`. The marks still in the text when you press enter are the images
  sent to the model with it, so deleting a mark takes its image back out, and one can be typed by
  hand. `narsil run "what is wrong in [image: ~/shot.png]?"` sends one the same way.
- **Anything else**, a directory included, goes in as its path, written plainly whatever quoting the
  terminal pasted it with. The agent reads it with its own tools, as it would any path you typed.
  With the session on [another machine](ssh.md) the path is still one on this machine.

Several dropped at once go in together. An image is read when the message is sent, and a message is
not sent with one missing: a file that has gone, is not an image, or is over 3.9 MB is said so and
the text is put back in the input. One message carries up to 20.

An image stays in the conversation and is sent again with each request, as the text before it is,
until the conversation is compacted. After that it is no longer sent: what the model made of it is in
the summary.

A model that reads no images refuses a request that has one. narsil then makes the request again
with each image's name in its place, says so, and goes on sending that model the names. The images
stay in the transcript: change to a model that reads them with `/model` and it is sent them.

## Commands

Slash commands complete as you type: the rest of the best match shows dimmed, tab or the right arrow
takes it, and more tabs walk through the others. After `/cd`, tab completes folder names the same way.

`/new` `/clear` `/clearsession` `/sessions` `/resume <id>` `/continue` `/resend` `/compact` `/goal [objective]`
`/pause` `/budget` `/cleargoal` `/agents` `/back` `/cd <dir>` `/ssh [host [dir] | off]` `/files` `/panel` `/model [text]`
`/provider [name]` `/memory [query]` `/remember <text>` `/forget <id>` `/trace` `/stats` `/usage`
`/logs [errors]` `/theme [name]` `/keys` `/config` `/vault` `/mcp` `/packs` `/phone [on | off | pair | forget <phone>]` `/doctor`
`/kubenodes`
`/kubeconfig [context]` `/auto` `/ask`
`/reload` `/daemonrestart` `/wizard` `/title <text>` `/help`.

[Packs](packs.md) add commands of their own. They complete like the rest, are listed in `/help`
under "From packs", and get a section of the super bar named after the pack.

<p align="center"><img src="img/pack-super.png" alt="The super bar with a Demo section after narsil's own, holding the demo pack's /sites and /site commands" width="880"></p>

### The super bar

Every command, a few keys away. A small tab on the right of the input's frame, `◆ super · /`, is
always there to say so. Tap `/` in an empty input, or click the tab, and the bar slides out of
it: a drawer standing on the input, with the commands in a strip.

The slash is the bar's key only while the input is empty: with something typed it is a
character like any other, and pressed twice in an empty input it puts the bar away and types
itself, so a message can still start with one. `super_bar` under `[keys]` names another key;
one with a modifier, such as `ctrl+space`, brings the bar up whatever is typed. (A `` ` `` there
is read as `/`: it was the key for one release, and was written into every config that release
saved. `backtick` means the key itself.)

A command can still be typed by hand, straight through. `/goal fix the tests` brings the bar up
on its slash and jumps about in it on `goal`; the space, which the bar has no use for, shows it
was a command being written, and the bar goes away leaving `/goal ` in the input for the rest.
Anything typed that way arrives whole, `/etc/hosts` too. Only once you have moved about in the
bar with the arrows is what you typed taken to have been for the bar alone.

The commands stand in sections, named on the drawer's frame, and the strip shows one section at a
time:

| | Section | Commands |
|---|---|---|
| 1 | Goal | `/goal` `/continue` `/pause` `/budget` `/cleargoal` `/agents` `/back` |
| 2 | Session | `/new` `/clear` `/clearsession` `/sessions` `/resume` `/title` `/cd` `/ssh` `/compact` `/resend` `/quit` |
| 3 | Model | `/model` `/provider` `/auto` `/ask` `/voice` |
| 4 | Memory | `/memory` `/remember` `/forget` `/vault` |
| 5 | View | `/panel` `/files` `/theme` |
| 6 | Inspect | `/trace` `/stats` `/usage` `/logs` `/kubenodes` `/kubeconfig` |
| 7 | System | `/doctor` `/config` `/reload` `/keys` `/mcp` `/packs` `/daemonrestart` `/wizard` `/help` |

Once you have run a command, a section `Recent` stands in front of them with the last six run,
the latest first, and the bar opens on it. It is section 0; the others keep their numbers.

**Getting about.** Up and down (or shift+tab and tab) go from section to section, round at the
ends, and each section remembers where the light was left in it. Left and right move the light
from command to command, and at the end of a section go on into the next, so holding right still
crosses every command. A digit goes straight to the section it numbers. With the mouse, run the
pointer across the strip and the command under it lights up; over a section's name on the frame,
that section shows, and a click on the name does the same. A section too long for a narrow window
slides under the pointer so that one pass crosses all of it, and a `›` or `‹` on the frame says
there is more that way. Nothing is lit until you move the mouse or press a key.

**Letters jump**, wherever the command is, and the section showing follows the light. Letters
that spell the start of a name narrow to it: `k`, `e` goes to `/keys` and `k`, `8` to
`/kubenodes`. The same first letter again goes to the next command starting with it. Where no name
starts with what you typed, the letters are looked for at the start of the words that say what
each command takes and does: `t`, `o`, `k` finds the tokens of `/stats`, and `e`, `r`, `r` the
errors of `/logs`. From three letters on, letters that start nothing are looked for anywhere in
a name, together: `n`, `o`, `d` finds `/kubenodes`. Letters typed more than a second apart start
a new word.

**The line under the strip** says what the lit command does and how things stand now: the model
and theme in use, whether the panel and the file explorer are showing, which of `/auto` and
`/ask` is on, where the session is working. A command that does not apply as things stand is
dimmed, the arrows pass over it, and the line says why: `/back` outside a subagent, `/pause`
with nothing running, `/continue` and `/resend` while it is already working, and what needs a session before
there is one.

**Picking.** A click or enter picks the lit command. One that takes nothing (`/trace`, `/panel`)
runs at once. One that takes something, whether it must (`/remember`) or may (`/memory`), is put in
the input with a space after it: type what it is to be told, or nothing, and press enter, as if
you had typed the command by hand. `/goal` opens the list of goals, where `n` starts a new one;
with no goals yet it waits in the input to be told what to achieve.

**Choices.** A command marked `▾` has choices the bar offers itself: `/theme` the themes,
`/model` every model the providers offer, `/provider` the providers, `/logs` errors or warnings.
Enter on one swaps the strip for its choices, with the one in use lit. Left, right, letters and
the mouse move among them as among commands, and enter or a click runs the command with the
choice lit. A theme is tried on as the light passes over it, and the one you had comes back if
you leave without picking. The command itself stands first on the strip: picked, it waits in the
input as before, for a filter or a name typed by hand. The models are asked for the first time
they are wanted and kept until `/reload`. Esc, backspace, up or down goes back to the commands.

Esc, a click elsewhere, or typing anything else puts the bar away.

A tap is enough, and the bar stays up once the key is let go. Held down, the key does no harm:
its repeats, which come faster than any finger can tap, are not taken for a second tap, the
bar stays up under them, and none of them is typed; nor is what it goes on repeating if it is
still down when the bar closes. A `/` with text already in the input, or with ctrl or alt held,
is an ordinary character; so is one pasted in, which never comes through as a key.

`/config` lists every setting in `config.toml`, in the file's order, with the comment that says what
it is for. Enter switches a true/false setting or starts typing a new value (a list as words and
commas, or as TOML); what cannot be a setting is refused as it is typed. `d` puts the selected
setting back to its default and `D`, pressed twice, puts them all back except the model and the
providers, MCP servers and SSH hosts you added. `u` and `U` undo changes not yet saved, `/` narrows the list,
and `s` saves: the changes are written to `config.toml` as it stands then, and the daemon reads it
at once. A `*` marks a change not yet saved, and esc with changes not saved asks again before it
closes. Saving writes the file afresh, as `narsil setup` does, so comments of your own in it are
not kept. The key bindings, `mouse`, `show_thinking` and `kube_context` are read when the TUI starts, so they take
effect in the next one.

`/doctor` looks narsil over on this machine and shows what it finds in a window, a check a line:
the configuration and guidance files, the model and each backend (whether its key is there and
whether it answers), the daemon and whether it is the same version as the narsil you are typing
into, its service, sudo, permissions, memory, telemetry, llmfit, the Obsidian vault and voice.
`✓` is as it should be, `·` is worth knowing, `!` works but wants looking at, `✗` is missing or out
of reach; the head of the window says how it all stands. The checks show as they come in, the
backends, asked over the network, last. `r` looks again, up and down scroll, esc closes. It is
`narsil doctor` from the shell, and changes nothing.

`/vault` shows how the Obsidian vault is reached and why it is away when it is, looks for it again,
and changes its settings: see [Obsidian](obsidian.md#a-vault-on-a-network-drive).

`/mcp` lists the MCP servers and where each stands, and adds, signs in to, switches on and off and
removes them: see [MCP servers](mcp.md#in-the-tui).

`/ssh` lists the machines a session can work on and moves the one on screen to a host, where its
shell and file tools then act, with nothing of narsil's installed there. While it is on a host, `⇄`
and the host's name stand in orange in the header, the status line and the frame of the input, and
on anything you are asked to approve. `/ssh <host> [directory]` goes straight there and `/ssh off`
comes back: see [Another machine over SSH](ssh.md).

<p align="center"><img src="img/ssh.png" alt="The /ssh window with a session moved to the host forge: the host's name in orange in the header, on the frame of the input and in the status line" width="880"></p>

`/packs` lists the packs added, what each brings and whether it is in use, and adds, updates,
switches on and off and removes them: see [Packs](packs.md#in-the-tui).

<p align="center"><img src="img/packs.png" alt="The /packs window: the demo pack listed as on, at its commit, with the server, the two commands and the context file it brings" width="880"></p>

`/daemonrestart` stops the daemon and starts it again with the narsil program as it is on disk now
(after an update, say), and gives every open tab a new connection with its session taken up again.
Work that was in flight is suspended: goals pick up by themselves, a chat with `/continue`.

`/wizard` (or `/setup`) sets narsil up again without leaving it: the terminal is given to
`narsil setup`, which asks what it asked the first time (backend, key, model, permissions, sudo,
vault) and offers what was answered then. When it is done, Enter brings the TUI back, the daemon is
restarted on the new settings and every tab is reconnected. Left halfway with ctrl+c, it changes
nothing it had not yet saved, and the TUI comes back as it was.

## Voice

Voice goes through commands you choose, so any recorder and speech-to-text engine can be used:

```toml
[voice]
enabled = true
record_command = "pw-record --rate 16000 --channels 1 {file}"
transcribe_command = "whisper-cli -m ~/models/ggml-base.en.bin -f {file} -nt -np"
speak_command = ""          # optional text-to-speech; receives each reply on stdin
```

F2 starts recording, F2 again stops it and puts the transcript in the input box.
