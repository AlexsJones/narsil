#!/bin/bash
# Remake the pack screenshots in docs/img: the /packs window asking whether to
# trust the demo pack, the packs listed, and the demo pack's /sites window.
#
# The pack is https://github.com/AlexsJones/narsil-demo-pack, cloned as anyone
# would add it (PACK_SOURCE names another place to clone it from). Its data is
# made up, so the pictures are the same every time. Needs what make.sh needs.
#
#   cargo build && docs/screenshots/packs.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
bin=${NARSIL_BIN:-$repo/target/debug}
python=${PYTHON:-python3}
out=$repo/docs/img
source=${PACK_SOURCE:-https://github.com/AlexsJones/narsil-demo-pack}
# A place of its own, with a plain path: the pack's path shows in the trust question.
demo=/tmp/narsil-demo
T=narsil-packs COLS=118 ROWS=32

# The renderer looks for fonts with the real home: fontconfig finds a user's own fonts under it.
home=$HOME
export HOME=$demo/home NARSIL_HOME=$demo/nh NARSIL_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/tmp}/narsil-demo
tmux kill-session -t $T 2>/dev/null || true
"$bin/narsil" stop >/dev/null 2>&1 || true
rm -rf /tmp/narsil-demo
mkdir -p $demo/home/project "$out"
"$bin/narsil" setup --yes --provider mock --name demo --model scripted >/dev/null
# -i.bak, then the copy removed: the one way GNU and BSD sed both edit in place.
sed -i.bak -e 's/^theme = .*/theme = "gruvbox"/' \
  -e '/^\[llmfit\]/,/^\[/ s/^command = .*/command = ""/' $NARSIL_HOME/config/config.toml
rm -f $NARSIL_HOME/config/config.toml.bak

keys() { tmux send-keys -t $T "$@"; }
say() { tmux send-keys -t $T -l "$1"; keys Enter; }
screen() { tmux capture-pane -p -t $T; }
wait_for() {
  for _ in $(seq 1 $((${2:-30} * 5))); do
    if screen | grep -qE "$1"; then return 0; fi
    sleep 0.2
  done
  echo "timed out waiting for: $1" >&2
  return 1
}
shot() {
  sleep "${2:-0.8}"
  tmux capture-pane -e -p -t $T | HOME=$home "$python" "$here/render.py" "$out/$1.png" --cols $COLS --size 24 --pad 22
}

tmux new-session -d -s $T -x $COLS -y $ROWS -c $demo/home/project "bash --norc --noprofile"
sleep 0.5
say "export PS1='\$ ' PATH=$bin:/usr/bin:/bin COLORTERM=truecolor TERM=xterm-256color; clear"
sleep 0.3
say "narsil"
wait_for "enter send" 20

# Adding a pack: what it will run, and the question.
say "/packs"
wait_for "add a pack" 10
keys a
tmux send-keys -t $T -l "$source"
keys Enter
wait_for "Trust it\?" 60
shot pack-trust 0.6

# Trusted: the packs, and what the one selected brings.
keys y
wait_for "done\." 60
keys Enter
wait_for "command  /sites" 10
keys Up
shot packs 0.6
keys Escape
sleep 0.3

# A pack's commands are taken up when narsil is next started.
say "/quit"
sleep 0.8
say "clear; narsil"
wait_for "enter send" 20

# The pack's section of the super bar: `/` held down is the key repeating.
tmux send-keys -t $T -l "///"
wait_for "Demo" 10
keys 8
shot pack-super 0.8
keys Escape
sleep 0.4

# One of its commands: the tool's answer, drawn as a table.
say "/sites"
sleep 0.8
# A command that takes something after it is first filled in by enter, then run by the next.
screen | grep -q "Brackmoor" || keys Enter
wait_for "Brackmoor" 20
shot pack-view 0.6

# A row opened, and a row of that: the trail is in the title.
keys Enter
wait_for "POWER" 20
keys Down
keys Enter
wait_for "ROLE" 20
shot pack-open 0.6
keys Escape; keys Escape; keys Escape
sleep 0.3

say "/quit"
sleep 0.5
tmux kill-session -t $T 2>/dev/null || true
narsil stop >/dev/null 2>&1 || "$bin/narsil" stop >/dev/null 2>&1 || true
echo "wrote pack-trust, packs, pack-super, pack-view and pack-open to $out"
