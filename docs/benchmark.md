# narsil against Claude Code, on one task

A first measurement, not a verdict: one small task, a handful of runs. It is here so that the claim
that narsil carries less on every call has a number behind it, and so that the number can be checked and beaten.

## The task

`bench/inventory` is a small Python project with four planted bugs and a failing test suite. The
tool is asked to fix the bugs without touching the tests, then to add a `--json` flag with a test
for it (`bench/prompt.txt`). A script the tool never sees (`bench/check.py`) scores ten things: the
tests as they were given, the tool's own suite, that there is a test for the flag, that the text
report still works, and the JSON output field by field.

Both tools used the same model, Claude Sonnet 5.5, on 27 November 2026, each run in a fresh copy of
the project. narsil 0.5.1 ran as a new instance with nothing in its memory. Claude Code 2.1.332 ran
headless (`claude -p`) with its file and shell tools and no MCP servers.

## What was found

| Run | Score | Wall time | Model calls | Tokens in | of which read from cache | Tokens out |
| --- | --- | --- | --- | --- | --- | --- |
| narsil 1 | 10/10 | 23 s | 6 | 72,120 | 56,967 | 3,007 |
| narsil 2 | 10/10 | 17 s | 4 | 43,718 | 29,381 | 2,319 |
| narsil 3 | 10/10 | 19 s | 4 | 43,689 | 29,002 | 2,670 |
| Claude Code 1 | 10/10 | 21 s | 4 | 114,664 | 94,448 | 3,032 |
| Claude Code 2 | 10/10 | 159 s | 8 | 253,168 | 228,897 | 5,634 |
| Claude Code 3 | 10/10 | 154 s | 7 | 217,490 | 193,775 | 4,976 |
| Claude Code 4 | 10/10 | 23 s | 4 | 114,282 | 94,523 | 3,232 |

- **As accurate.** Every run of both passed all ten checks, and neither changed the tests it was given.
- **As fast as Claude Code at its best.** narsil took 17 to 23 seconds; Claude Code 21 to 23 on two
  runs and about two and a half minutes on the other two. In the slow two only half a minute was
  spent waiting on the model; where the rest went was not recorded.
- **Fewer tokens.** narsil sent 44 to 72 thousand tokens in a run, Claude Code 114 to 253 thousand.
  The difference is what each carries on every call before any work: about 7 thousand tokens of
  instructions and tools for narsil, 25 to 30 thousand for Claude Code as it was set up here.
  Claude Code reported $0.12 to $0.18 a run; narsil's runs were not priced.

## What it does not show

- The task is small: four to eight calls to the model. It gives no room for what narsil is built
  for (work that is interrupted, outgrows its context, or is taken up again in a later session),
  or for where narsil has been slow (a long goal working one small step at a time).
- It was not quite like for like. Claude Code ran with its user's own instructions and skills
  loaded, which is part of what it carried on each call.
- Three or four runs each is few. The spread within Claude Code's own runs is wider than the
  difference between the tools on the faster ones.

## Running it

```sh
cargo build
bench/run.sh narsil claude-sonnet-5-5 ANTHROPIC_API_KEY
bench/run.sh claude claude-sonnet-5-5
```

Each prints the score, the time, the calls and the tokens; what the tool did and said is kept
under `bench/out/`. Both spend real money or quota.
