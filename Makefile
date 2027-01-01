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

#
#   make release
#
# Out of the development build and onto the latest release, as a user has it:
# Homebrew's narsil is installed or brought up to date, cargo's copy in
# ~/.cargo/bin is taken away so that only one narsil is left on this machine,
# and the systemd unit is pointed at Homebrew's and the daemon restarted on it.
# This is the cure for "out of date" warnings that come of the daemon running
# one of the two and `narsil` on PATH being the other. `make dev` goes back.

.PHONY: dev desktop release

BREW_NARSIL = $(shell brew --prefix)/bin/narsil

dev:
	cargo install --path . --profile local
	$(HOME)/.cargo/bin/narsil service install
	$(HOME)/.cargo/bin/narsil restart

desktop:
	cargo install --path . --profile local --features desktop
	$(HOME)/.cargo/bin/narsil service install
	$(HOME)/.cargo/bin/narsil restart
	$(HOME)/.cargo/bin/narsil ui --install

release:
	brew update --quiet
	brew list --cask narsil >/dev/null 2>&1 || brew install AlexsJones/narsil/narsil
	brew upgrade --cask narsil
	-cargo uninstall narsil
	$(BREW_NARSIL) service install
	$(BREW_NARSIL) restart
	$(BREW_NARSIL) --version
