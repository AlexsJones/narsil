#!/bin/bash
# Remake the SSH screenshots in docs/img: the /ssh window with a session moved
# to a host, a command on that host waiting to be approved, and commands of
# the user's own (`!`) run on it.
#
# No machine is reached. A stand-in for `ssh` takes what narsil would hand the
# real one and runs it here, in a directory that plays the host's disk, and
# answers for the host's name. The hosts are made up, so the pictures are the
# same every time. Needs what make.sh needs.
#
#   cargo build && docs/screenshots/ssh.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
bin=${NARSIL_BIN:-$repo/target/debug}
python=${PYTHON:-python3}
out=$repo/docs/img
# A place of its own, so the other scripts' demo is left as it is.
demo=/tmp/narsil-ssh-demo
T=narsil-ssh COLS=118 ROWS=32

# The renderer looks for fonts with the real home: fontconfig finds a user's own fonts under it.
home=$HOME
export HOME=$demo/home NARSIL_HOME=$demo/nh NARSIL_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/tmp}/narsil-ssh-demo
tmux kill-session -t $T 2>/dev/null || true
"$bin/narsil" stop >/dev/null 2>&1 || true
rm -rf $demo
mkdir -p $demo/home/project $demo/far/bin $demo/srv "$out"
cp -r "$here/tideline" $demo/srv/tideline
printf 'Run the tests with `python3 -m unittest -q` before saying anything is done.\n' > $demo/srv/tideline/AGENTS.md

# The stand-in. `/srv` on the host is a directory here, and the host says it is `dev@forge`.
cat > $demo/far/bin/id <<'EOF'
#!/bin/sh
echo dev
EOF
cat > $demo/far/bin/hostname <<'EOF'
#!/bin/sh
echo forge
EOF
cat > $demo/far/ssh <<EOF
#!/bin/bash
while [ \$# -gt 0 ]; do case "\$1" in -o|-l|-p|-i) shift 2;; -T) shift;; *) break;; esac; done
shift
PATH=$demo/far/bin:\$PATH; export PATH
# A command of the shell tool's comes on the standard input; the rest are the one argument.
# It is passed on a line at a time, and not waited for: the line stays open after the command has ended.
there() { while IFS= read -r line || [ -n "\$line" ]; do printf '%s\n' "\${line//\/srv\//$demo/srv/}"; done; }
cd $demo/srv && sh -c "\$(printf '%s' "\$1" | sed "s|'/srv/|'$demo/srv/|g")" > $demo/far/said 2>&1 < <(there 2>/dev/null)
sed "s|$demo/srv/|/srv/|g" $demo/far/said
EOF
chmod +x $demo/far/ssh $demo/far/bin/id $demo/far/bin/hostname

"$bin/narsil" setup --yes --provider mock --name demo --model scripted >/dev/null
# -i.bak, then the copy removed: the one way GNU and BSD sed both edit in place.
sed -i.bak -e 's/^theme = .*/theme = "gruvbox"/' \
  -e '/^\[llmfit\]/,/^\[/ s/^command = .*/command = ""/' \
  -e "/^\[ssh\]/,/^\[/ s|^program = .*|program = \"$demo/far/ssh\"|" $NARSIL_HOME/config/config.toml
rm -f $NARSIL_HOME/config/config.toml.bak
"$bin/narsil" ssh add forge dev@forge.brackmoor.example:2222 --dir /srv/tideline >/dev/null
"$bin/narsil" ssh add kiln dev@kiln.brackmoor.example >/dev/null

# What the scripted model does when asked for the tests.
cat > $demo/script.txt <<'EOF'
? tests
!bash python3 -m unittest -q ;; !say The tests pass on forge.
EOF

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
say "export PS1='\$ ' PATH=$bin:/usr/bin:/bin COLORTERM=truecolor TERM=xterm-256color NARSIL_MOCK_SCRIPT=$demo/script.txt; clear"
sleep 0.3
say "narsil"
wait_for "enter send" 20

# The hosts, and the session moved to one of them.
say "/ssh"
sleep 0.8
# A command that takes something after it is first filled in by enter, then run by the next.
screen | grep -q "add a host" || keys Enter
wait_for "add a host" 10
keys Down
keys Enter
wait_for "will work on forge" 20
shot ssh 0.6
keys Escape
sleep 0.3

# Something asked for on the host: the question says which machine it would run on.
say "run the tests on the build host"
wait_for "wants to run bash" 20
shot ssh-approval 0.6
keys n
sleep 0.8

# Commands of the user's own, on the host: one run, one being typed.
say "/new"
sleep 0.6
say "! ls"
wait_for "AGENTS.md" 20
sleep 0.4
tmux send-keys -t $T -l "! python3 -m unittest -q"
shot shell 0.9
keys C-c
sleep 0.3

say "/quit"
sleep 0.5
tmux kill-session -t $T 2>/dev/null || true
"$bin/narsil" stop >/dev/null 2>&1 || true
echo "wrote ssh, ssh-approval and shell to $out"
