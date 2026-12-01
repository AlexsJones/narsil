#!/bin/bash
# Remake docs/img/vault.gif: the /vault window, filmed the way film.sh films the demo.
#
# A vault on a drive that goes away and comes back: the window says why it is away, looks
# again when asked, and changes two settings. The drive going is played by moving the vault
# aside and leaving an empty folder in its place, which is what an unmounted drive leaves.
# Needs tmux, Pillow, fc-match and ffmpeg.
#
#   cargo build && docs/screenshots/vault.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
bin=${NARSIL_BIN:-$repo/target/debug}
python=${PYTHON:-python3}
demo=/tmp/narsil-demo
T=narsil-vault COLS=104 ROWS=22 FPS=5

# The renderer looks for fonts with the real home: fontconfig finds a user's own fonts under it.
home=$HOME
export HOME=$demo/home NARSIL_HOME=$demo/nh NARSIL_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/tmp}/narsil-demo
tmux kill-session -t $T 2>/dev/null || true
"$bin/narsil" stop >/dev/null 2>&1 || true
rm -rf /tmp/narsil-demo
vault=$demo/home/nas/Vault
mkdir -p $demo/home/project $demo/frames $vault/.obsidian $vault/Projects
printf '# Tideline\n\nThe feed drops connections when it is busy.\n' > $vault/Projects/Tideline.md
"$bin/narsil" setup --yes --provider mock --name demo --model scripted >/dev/null
# -i.bak, then the copy removed: the one way GNU and BSD sed both edit in place.
sed -i.bak -e 's/^theme = .*/theme = "gruvbox"/' \
  -e "/^\[obsidian\]/,/^\[/ s|^vault = .*|vault = \"~/nas/Vault\"|" \
  -e '/^\[llmfit\]/,/^\[/ s/^command = .*/command = ""/' $NARSIL_HOME/config/config.toml
rm -f $NARSIL_HOME/config/config.toml.bak

keys() { tmux send-keys -t $T "$@"; }
# Typed as a person types, so that it can be read as it goes in.
type_in() { local text=$1 i; for ((i = 0; i < ${#text}; i++)); do tmux send-keys -t $T -l "${text:i:1}"; sleep 0.045; done; sleep 0.4; keys Enter; }
wait_for() { for _ in $(seq 1 $((${2:-30} * 5))); do if tmux capture-pane -p -t $T | grep -qE "$1"; then return 0; fi; sleep 0.2; done; echo "timed out waiting for: $1" >&2; return 1; }

tmux new-session -d -s $T -x $COLS -y $ROWS -c $demo/home/project "bash --norc --noprofile"
sleep 0.5
tmux send-keys -t $T -l "export PS1='\$ ' PATH=$bin:/usr/bin:/bin COLORTERM=truecolor TERM=xterm-256color; clear"; keys Enter
sleep 0.3
tmux send-keys -t $T -l "narsil"; keys Enter
wait_for "◈ vault ·" 20

# The camera: the terminal as it stands, FPS times a second, until told to stop.
( n=0; while [ ! -e $demo/cut ]; do tmux capture-pane -e -p -t $T > $demo/frames/$(printf '%05d' $n).ansi 2>/dev/null || break; n=$((n + 1)); sleep $(awk "BEGIN{print 1/$FPS}"); done ) &
camera=$!
sleep 1.2

mv $vault $vault.unmounted; mkdir $vault      # the drive goes
type_in "/vault"
wait_for "away: no vault" 10; sleep 3
rmdir $vault; mv $vault.unmounted $vault      # and comes back
keys Enter                                    # look again
wait_for "connected" 10; sleep 2
for _ in 1 2 3; do keys Down; sleep 0.4; done # the wait, for a drive on a slow link
keys Enter; sleep 0.8; keys BSpace; sleep 0.3
tmux send-keys -t $T -l "1"; sleep 0.2; tmux send-keys -t $T -l "0"; sleep 0.7; keys Enter
wait_for "kept in config.toml" 10; sleep 2
for _ in 1 2 3; do keys Down; sleep 0.4; done # and a switch
keys Enter; sleep 2.2
keys Escape; sleep 1.5

touch $demo/cut; wait $camera 2>/dev/null || true
tmux kill-session -t $T
"$bin/narsil" stop >/dev/null 2>&1 || true

# Each reading drawn as a frame, then the frames put together with one palette for them all.
n=0
for f in $demo/frames/*.ansi; do
  HOME=$home "$python" "$here/render.py" "${f%.ansi}.png" --cols $COLS --rows $ROWS --size 16 --pad 14 --square < "$f" >/dev/null &
  n=$((n + 1)); if [ $((n % 8)) -eq 0 ]; then wait; fi
done
wait
ffmpeg -loglevel error -y -framerate $FPS -pattern_type glob -i "$demo/frames/*.png" \
  -vf "split[a][b];[a]palettegen=max_colors=96:stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
  -loop 0 "$repo/docs/img/vault.gif"
echo "$n frames, $(du -h "$repo/docs/img/vault.gif" | cut -f1): $repo/docs/img/vault.gif"
