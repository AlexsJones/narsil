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

#
#   make desktop
#
# The same with the window in it: `narsil ui` opens narsil as a desktop
# application, and narsil is put among the desktop's applications to be opened
# from its icon (an entry and icons under ~/.local/share on Linux, narsil.app
# in ~/Applications on a Mac). On Linux the build needs the WebKitGTK
# development packages: docs/desktop.md names them. `make dev` afterwards goes
# back to a narsil without the window; `narsil ui --uninstall` takes the icon away.

.PHONY: dev desktop

dev:
	cargo install --path .
	$(HOME)/.cargo/bin/narsil service install
	$(HOME)/.cargo/bin/narsil restart

desktop:
	cargo install --path . --features desktop
	$(HOME)/.cargo/bin/narsil service install
	$(HOME)/.cargo/bin/narsil restart
	$(HOME)/.cargo/bin/narsil ui --install
