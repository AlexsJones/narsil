# Development: get the code in this tree running as the local agent.
#
#   make dev
#
# Rebuilds the release binary, installs it as ~/.cargo/bin/narsil, points the
# systemd unit at it, and restarts the daemon so the running agent is the new
# binary. Run it after pulling new changes; the daemon restart keeps sessions
# and work in flight.
#
# The service-install and restart steps name the binary in full rather than as
# bare `narsil`: a Homebrew `narsil` earlier on PATH (e.g. /home/linuxbrew/...)
# would otherwise re-point the unit at, and restart, the stale copy it shadows.

.PHONY: dev

dev:
	cargo install --path .
	$(HOME)/.cargo/bin/narsil service install
	$(HOME)/.cargo/bin/narsil restart
