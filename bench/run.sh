#!/bin/bash
# One run of the task through one tool, scored by a check the tool never sees.
#
#   bench/run.sh narsil  [model] [key-env]     e.g. bench/run.sh narsil claude-sonnet-5-5 ANTHROPIC_API_KEY
#   bench/run.sh claude  [model]               Claude Code, headless, with whatever it is signed in as
#
# Each run works in a fresh copy of bench/inventory, and narsil in an instance of its own
# with no memory. Prints one line: the score, the wall time, the calls and the tokens.
# Results are kept under bench/out/ (not in git). docs/benchmark.md has what was found.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tool=${1:?narsil or claude}; model=${2:-claude-sonnet-5-5}; key=${3:-ANTHROPIC_API_KEY}
bin=${NARSIL_BIN:-$here/../target/debug/narsil}
out=$here/out; mkdir -p "$out"
id=$tool-$(date +%H%M%S); work=$out/$id
cp -r "$here/inventory" "$work"
git -C "$work" init -q -b main && git -C "$work" add -A && git -C "$work" -c user.name=bench -c user.email=bench@example.org commit -q -m task
cd "$work"
start=$(date +%s.%N)
if [ "$tool" = claude ]; then
  env -u CLAUDECODE -u CLAUDE_CODE_ENTRYPOINT claude -p "$(cat "$here/prompt.txt")" --model "$model" --output-format json \
    --allowedTools "Bash Read Edit Write Glob Grep" --strict-mcp-config --no-session-persistence < /dev/null > "$out/$id.raw.json" 2> "$out/$id.err"
else
  export NARSIL_HOME=$out/$id.home NARSIL_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/tmp}/narsil-bench-$$
  "$bin" setup --yes --provider anthropic --model "$model" --api-key-env "$key" --no-test > /dev/null
  sed -i -e '/^\[llmfit\]/,/^\[/ s/^command = .*/command = ""/' "$NARSIL_HOME/config/config.toml"
  "$bin" run --auto "$(cat "$here/prompt.txt")" < /dev/null > "$out/$id.out" 2> "$out/$id.err" || true
  "$bin" usage --json > "$out/$id.raw.json"
  "$bin" stop > /dev/null 2>&1 || true
fi
wall=$(echo "$(date +%s.%N) - $start" | bc)
python3 "$here/check.py" "$work" "$here/hidden" > "$out/$id.score.json"
python3 - "$tool" "$out/$id.raw.json" "$out/$id.score.json" "$wall" <<'PY'
import json, sys
tool, raw, score, wall = sys.argv[1], json.load(open(sys.argv[2])), json.load(open(sys.argv[3])), float(sys.argv[4])
if tool == "claude":
    u = raw["usage"]; calls = raw["num_turns"]
    new, write, read, out = u["input_tokens"], u["cache_creation_input_tokens"], u["cache_read_input_tokens"], u["output_tokens"]
else:
    t = raw["total"]; calls = t["calls"]
    new, write, read, out = t["input_new"], t["cache_write"], t["cache_read"], t["output"]
print(f"{tool}: {score['score']} · {wall:.0f}s · {calls} calls · {new + write + read} in ({read} read from cache, {write} written) · {out} out")
PY
