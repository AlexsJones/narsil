# Goals and work, in practice

This page is for the moment you wonder whether you are using goals properly: when one is needed,
when narsil has made a plan without being asked, what happens to either when you open another
session, and how to stay in charge of what is in flight.

The short of it:

- **A goal is what narsil checks the result against at the end.** "Build me a three.js website about
  castles" is one. You give it; narsil works until it holds, and says so.
- **Work items are waypoints.** The agent lays them out to find its way to the goal. You do not have
  to manage them or even read them. They are there to jump to when you want to see what happened at
  one: in the conversation, or in the trace.

The rest is in four parts: [how to think about it](#how-to-think-about-it), [a goal from start to
finish](#a-goal-from-start-to-finish), [recipes](#recipes) for the things you will want to do, and
[the commands](#reference).

## How to think about it

### Three ways of asking

Every request is one of these. Only the third is a goal.

| | You asked | What narsil does | When it stops |
| --- | --- | --- | --- |
| **A request** | "why does this test fail?" | Answers, or does the one thing | When the turn ends |
| **A request that grew a plan** | "build me a game for the browser" | Works on it, and once it is on its third file with no plan, lays one out. The plan hangs under what you asked for | When the turn ends. It waits for you, as any chat does |
| **A goal** | `/goal get the test suite passing`, or `narsil goal add "…"` | Says where the goal ends, lays out a plan, and keeps taking turns by itself | When the goal holds, when it needs you, or when its budget runs out |

So a plan appearing in the side panel does **not** mean you started a goal. A plan is how any larger
piece of work is carried; a goal is the promise to keep going unattended until it is done.

**When a goal is worth it:** when the work is longer than you want to sit through, when it should
carry on with the window closed or overnight, or when "done" is something that can be checked (the
tests pass, the page builds). **When it is not:** a question, a one-file fix, or anything you want
to steer step by step. Ask for those in a chat, and let a plan appear if the work turns out to need
one.

### What a goal adds to a plan

| | A plan in a chat | A goal |
| --- | --- | --- |
| Started by | narsil, when the work needs it | You: `/goal <objective>` or `narsil goal add` |
| Keeps going between turns | No: it waits for your next message | Yes: a supervisor starts the next turn |
| A finish line | None is recorded | Declared before it starts: the checks under `done when:`, or `open-ended` |
| Approvals | `[permissions] mode` (asks, unless you chose auto) | `[permissions] goal_mode` (auto, unless you chose otherwise) |
| After `narsil stop`, a crash, a reboot | Waits for `/continue` | Picks itself up |
| A budget | No | Time, turns or tokens: `/budget`, `narsil goal limit` |
| Where it works | The session you are in | A session of its own, titled `goal: …` |

A goal ends in one of four ways: the agent declares it complete (refused while items under it are
still open), it blocks because it needs something only you can give, a budget runs out and it
pauses, or it stalls (three turns in a row without using a tool) and pauses.

### What belongs to what

This is the part that makes session boundaries make sense.

- **The plan belongs to the directory.** Work items are Markdown notes filed by project
  (`~/.local/share/narsil/work/<project>/`, or `narsil/Work/<project>/` in an Obsidian vault). No
  session owns them.
- **A goal belongs to a directory too, and has one session of its own.** Starting a goal from a chat
  with `/goal` does not turn that chat into the goal: it makes the goal's session and moves you into
  it. Your chat is still there.
- **A session's panel shows what that session worked on,** plus what is unfinished in the directory.
  In the window, *This session* and *This directory* switch between the two.

What follows from that:

- Open a fresh session in the same directory and the existing plan is in the panel before you type
  anything. That is the directory's plan, not something the new session started.
- A new session is told where the work stands, so "carry on with the castles site" works without
  the old conversation. What carries over is the plan and [memory](memory.md), not the transcript.
- Two sessions in one directory see the same plan. An item taken by one is held by it while it is
  at work; the other cannot take it.
- Closing the window, the terminal or the laptop lid changes nothing about a goal. The daemon owns
  it.

## A goal from start to finish

Ten minutes, in any directory you do not mind a file appearing in.

**1. Start it.**

```sh
mkdir castles && cd castles
narsil goal add "build me a small website about castles"
```

```
goal 556cymdj started; the agent will work on it until it is done or blocked
  watch:   narsil -s 5nthymdh
  status:  narsil goal show 556cymdj
  pause:   narsil goal pause 556cymdj
```

Two ids: `556cymdj` is the goal, `5nthymdh` is the session it works in. In the TUI or the window,
`/goal build me a small website about castles` does the same and puts you in that session.

**2. See where it says it ends.** The first thing the agent does is declare the finish line. It is
in the panel under the goal (`done when:`), and in the journal:

```sh
narsil goal show 556cymdj
```

```
goal 556cymdj  [active]  turn 1  started 3s ago
  dir:     /home/me/castles
  session: 5nthymdh   (narsil -s 5nthymdh)

build me a small website about castles

12-31 14:41  status   created
12-31 14:41  progress done when: index.html opens with three castles on it; python3 -m http.server serves it without errors
```

If it says `open-ended` instead, nothing in what you asked says when to stop. narsil asks how long
it may work, and pauses it after an hour if you do not say.

**3. Watch the waypoints.** These are the work items: the agent's own route to the goal.

```sh
narsil work
```

```
▾ A page about castles
  ✓ Write the page
  ▶ Add the three castles  (session 5nthymdh)
  · Check it is served  (after Add the three castles)

0 ready, 1 in progress, 0 waiting on the user, 1 blocked, 1 done
```

`✓` done, `▶` in progress (and who holds it), `○` ready, `·` blocked by another item, `?` waiting on
you. The side panel shows the same thing live.

**4. Jump to one.** You do not need to follow along, but any waypoint is a way back into what
happened there:

```sh
narsil work "Add the three castles"     # what it rested on, what was done, the evidence
narsil trace 556cymdj                   # every step, with the time and tokens each took
```

In the TUI, put the keyboard in the panel (`tab`) and move up and down: the conversation follows,
jumping to where each item was last touched. In the window, click an item.

**5. Let it finish.**

```sh
narsil goal list -a
```

```
id        status    turns   age  objective
556cymdj  completed     1    9s  build me a small website about castles
```

`narsil goal show` now ends with the agent's summary: what was done, where it is, and how it
checked. The plan stays on record with every item ticked.

## Recipes

### See everything that is in flight

```sh
narsil goal list        # goals that are active, paused or blocked (-a for finished ones too)
narsil work             # this directory's plan
narsil status           # what the daemon is doing right now
```

In the TUI or the window, `/goal` with nothing after it lists the goals.

### Stop a goal, for now or for good

| You want | Do |
| --- | --- |
| It to wait | `narsil goal pause <id>`, `/pause`, or `esc` in the goal's session |
| It to carry on | `narsil goal resume <id>` or `/continue` |
| It to work only so long | `narsil goal limit <id> 30m` (or `2h`, `5t` for turns, `none`), or `/budget` |
| It gone | `narsil goal cancel <id>`. This cannot be taken back; the work already done stays on record |

A paused goal keeps everything: its plan, its journal, its session.

### Clear a plan you no longer want

`/cleargoal`, or `narsil work --clear` from the shell, drops what is unfinished in this directory
(and cancels this session's goal, if it has one). What was done stays on record as done. Use it
when the panel is showing a plan from last week that you have moved on from.

### Change the plan yourself

The notes are the source of truth, and the daemon notices an edit within about 20 seconds.

- **Drop an item:** set `status: dropped` in its note.
- **Add one:** write a note beside the others.
- **Answer a question:** an item marked `?` is waiting on you. Set its `status: done` and write the
  answer under `## Result`. A goal that was blocked on it starts again by itself.

Or simply say it in the session: "drop the README item", "do the tests before the docs".

### Pick up in another session, or tomorrow

```sh
narsil -c               # the latest session in this directory
narsil -s <session>     # a goal's own session, to watch it or read it back
```

Or start fresh with plain `narsil` in the same directory: the plan is already in the panel, and the
agent has been told where it stands, so "carry on with the plan" is enough to say.

### Find out why something was done

Start from the waypoint, not from the top of the conversation.

1. `narsil work "<item>"` for its result and evidence, or select it in the panel.
2. From there the conversation is at the place the item was last touched.
3. `/trace` (or `narsil trace <id>`) for the steps around it: what the model was sent, what each
   tool was called with, and what came back.

### Turn a chat's work into a goal

If a chat has grown a plan and you want it finished without you, start a goal for it in the same
directory, and say what finished means: `/goal finish the castles site: every item on the plan
closed and the page building`. The plan is the directory's, so the goal's session starts with it in
view rather than from nothing.

## Reference

| | |
| --- | --- |
| `narsil goal add "<objective>"` | Start a goal here (`--dir`, `--model`, `--ssh`) |
| `narsil goal list` / `show <id>` | Open goals; one goal's status and journal |
| `narsil goal pause` / `resume` / `cancel <id>` | Hold it, set it going, end it |
| `narsil goal limit <id> <30m\|2h\|5t\|none>` | How long it may work |
| `narsil work` / `narsil work "<item>"` | This directory's plan; one item in full |
| `narsil work --clear` | Drop what is unfinished here |
| `narsil trace <session or goal id>` | The steps that were taken |
| `/goal [objective]` | Start a goal, or list them |
| `/pause` `/continue` `/budget` | Hold, resume, and budget the goal in front of you |
| `/cleargoal` | Clear this directory's unfinished plan |
| `/panel` (`tab` in the TUI) | The goal and its work, beside the conversation |

Limits that apply to every goal are in `config.toml`:

```toml
[goals]
max_hours = 0            # pause after this long; 0: no limit
max_iterations = 0       # pause after this many turns
max_tokens = 0           # pause after this many tokens, subagents included
open_ended_hours = 1.0   # for a goal with no finish line; 0: never
```

How this is built, and why it survives a crash, is in [Continuity](continuity.md). The work graph
itself, and how items are handed to subagents, is in [Work and subagents](work.md).
