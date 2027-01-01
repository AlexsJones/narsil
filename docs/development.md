# Development

```sh
cargo test                                                   # everything that needs no model: about 5 seconds
NARSIL_HOME=/some/dir narsil setup --provider mock --yes    # an isolated instance with a scripted model
```

`NARSIL_HOME` puts config, data, state and the socket under one directory. The `mock` backend follows a
script embedded in the prompt (see `src/provider/mock.rs`), which is how stop/resume, crash recovery,
subagents and compaction are exercised without a model.
`tests/images.rs` holds the scenarios for images sent with a message; there the mock's `!images` step
answers with the images it was sent, and its model `mock/blind` refuses a request that has one.

## The narsil of this machine

```sh
make dev        # this checkout as the local agent: built, in ~/.cargo/bin, and what the daemon runs
make release    # back to the latest release, as a user has it: Homebrew's, and what the daemon runs
```

`make dev` and `make desktop` build with the `local` profile of `Cargo.toml`: optimised, but without
the link-time pass a release gets, and keeping between builds what did not change. The first build
takes a few minutes; one after a change, seconds. What is released is still built `--release`.

Two narsils on one machine (cargo's and Homebrew's) are what is behind a warning that the daemon is
one version and the program another: the unit runs one of them and `narsil` on the PATH is the
other. Each of the two commands leaves the unit and the PATH on the same one; `make release` also
takes cargo's copy away.

## Tests for memory and work in flight

There are three layers, and a change to memory, the work graph or the vault should leave all of them
passing.

| Layer | Where | What it pins down |
| --- | --- | --- |
| Unit | `#[cfg(test)]` in `src/` | One module at a time: the notes and their index, what is recalled for a request, the work graph's rules, what the exclude list closes, how the vault is searched. |
| Scenarios | `tests/memory.rs`, `tests/work.rs`, `tests/vault.rs` | The whole thing running: each test starts its own daemon with the scripted model (`tests/common/mod.rs`), has it do some work, and checks what was left behind: the notes on disk, what a later session is told before its model is called, what survives a `kill -9`, what reaches the model from a closed part of the vault (nothing). |
| Live | `tests/live.rs` | The same promises with a real model: does it write a dead end down and stay out of it next time, use a lesson, file work where the work is, look in the vault first. |

The scenarios check what narsil does with what a model tells it, and are exact and free. The live
tests check that a model, given narsil's prompt and tools, tells it, which is what changes when the
prompt, a tool's description or the model changes. They cost a few pence and run only when asked:

```sh
NARSIL_LIVE_PROVIDER=anthropic NARSIL_LIVE_MODEL=claude-sonnet-5-5 NARSIL_LIVE_KEY_ENV=MY_KEY_VARIABLE \
  cargo test --test live -- --ignored --nocapture --test-threads 1
```

`NARSIL_LIVE_PROVIDER` is a `narsil setup` preset (`anthropic`, `deepseek`, `openai`, ...) and
`NARSIL_LIVE_KEY_ENV` names the environment variable that holds the key. Each test prints what it
measured (how many times the failing script was run in each session, what was saved). A model's
behaviour varies from run to run, so a failure here is worth a second run before a conclusion.

A scenario that fails leaves its instance under the temporary directory (`narsil-test-*`) to be
looked at. When adding behaviour of this kind, add the scenario, then break the behaviour on purpose
and see the scenario fail: a test that cannot fail is not checking anything.

Source layout: `engine.rs` (the loop), `store.rs` (the database), `memory.rs` (the memory notes),
`work.rs` (the work graph),
`obsidian.rs` (vaults, notes and links), `telemetry.rs` (logs, recorded spans, traces),
`context.rs` (prompt assembly), `goals.rs` (the supervisor), `daemon.rs` and `client.rs` (the socket), `phone.rs` (the same for a phone, over the tailnet), `provider/` (backends),
`tools/` (what the model can call), `tui/` (the interface), `setup.rs`, `service.rs`, `voice.rs`.
`tests/` holds the scenarios and the live tests.

`tests/usage.rs` checks the account of tokens: that a request's receipt is the sum of its calls,
subagents and compaction included, and that each backend's way of reporting usage (served by a
stand-in) arrives as the same numbers. `tests/accuracy.rs` holds it to real backends and runs only
when asked for: a recorder between narsil and the backend keeps every answer, and narsil's record
must match it call for call.

```sh
NARSIL_LIVE_PROVIDER=deepseek NARSIL_LIVE_MODEL=deepseek-v4-pro NARSIL_LIVE_KEY_ENV=DEEPSEEK_API_KEY \
  cargo test --test accuracy -- --ignored --nocapture
NARSIL_LIVE_PROVIDER=local NARSIL_LIVE_MODEL=<model> NARSIL_LIVE_BASE_URL=http://127.0.0.1:8080/v1 \
  cargo test --test accuracy -- --ignored --nocapture
```

Run it after changing how a provider's usage is read, and for a backend narsil has not been checked
against.

`tests/local.rs` checks what narsil asks of llmfit, with a script standing in for it. A test instance
has no llmfit unless the test gives it one, so the suite is the same on a machine with llmfit
installed and on one without.

## Screenshots

The screenshots in these pages are made by `docs/screenshots/make.sh`. It walks a scripted session
through the TUI in tmux and draws each screen to a PNG from what the terminal holds, so they can be
remade whenever the interface changes. No model is called: the `mock` provider follows
`docs/screenshots/script.py`, working in a copy of the small project in `docs/screenshots/tideline/`.

```sh
cargo build && docs/screenshots/make.sh        # needs tmux, git, python3 with Pillow, fontconfig
```

`docs/screenshots/film.sh` films the same session for the animation at the top of the README
(`assets/demo.gif`): the terminal is read five times a second and each reading drawn as a frame. It
needs ffmpeg as well.

`docs/screenshots/desktop.py` makes the pictures of the desktop application (`desktop*.png`). It
plays the same scripted session, then opens the window on it and drives the real page through
WebKitGTK's WebDriver, taking each picture from what the web view drew. It needs a Linux desktop
build (`cargo build --features desktop`), `WebKitWebDriver` (with WebKitGTK), and a display; under
`xvfb-run` it needs none of yours.

`docs/screenshots/desktop-mac.py` makes the pictures of it on a Mac (`mac*.png`), each of the real
window as macOS draws it, and `docs/screenshots/desktop-film.py` films it: the tour at the top of the
README (`docs/img/mac-tour.gif`) and a clip of each scene, as MP4 and GIF, to post elsewhere. The
`mac*.png` there now are frames of those clips. The screen has to be unlocked for either. A Mac has
no WebDriver for the window, so a debug build runs the scripts added to the file `NARSIL_UI_DRIVE`
names. Both need a debug build (`cargo build --features desktop`) and leave for the terminal to record
the screen; the film needs macOS 15, ffmpeg and Pillow too.

`docs/screenshots/vault.sh` films the `/vault` window for `docs/img/vault.gif`, with a vault whose
drive goes away and comes back.

`docs/screenshots/packs.sh` makes the pack screenshots (`pack-*.png` and `packs.png`): it adds the
[demo pack](https://github.com/AlexsJones/narsil-demo-pack) through the `/packs` window and opens
its `/sites` window. The pack's data is made up, so the pictures come out the same each time.

`docs/screenshots/ssh.sh` makes the SSH screenshots (`ssh.png`, `ssh-approval.png` and `shell.png`). No machine
is reached: a stand-in for `ssh` runs what narsil would send in a directory that plays the host's
disk, and answers for the host's name. `tests/ssh.rs` checks working on another machine the same
way, with a stand-in, so those tests need no host either; `[ssh] program` is how both put it in.

## Releasing

The git tag is the version, and a release is a pull request merged.

While `main` holds anything that is not released, `.github/workflows/release-pr.yml` keeps one pull
request open, *Version 0.N.0*, from the branch `release/next`. It puts the next version in
`Cargo.toml` and `Cargo.lock` (the minor after the last release) and lists the commits the release
will hold; every push to `main` makes it again on top of `main`. **Merging it is the release**: the
workflow starts `release.yml` on `main` with *publish* ticked. For another version (a patch, or
1.0.0), run *release pr* by hand from the Actions tab with that version, and the pull request is
made again for it.

The pull request is opened by GitHub Actions, so `ci` does not run on it: it changes two lines, and
`main` beneath it has been tested. It needs *Allow GitHub Actions to create and approve pull
requests* switched on in the repository's Actions settings.

A release can still be made without it. Put the version in `Cargo.toml` and `Cargo.lock` on `main`,
then either:

- **From GitHub**: Actions, *release*, *Run workflow*, on `main` with *publish* ticked. It tags the
  commit with the version in `Cargo.toml` once the Linux builds are done, and releases it. It refuses, before
  building anything, on another branch or when that version is already tagged on another commit.
- **From a checkout**: push the tag.

  ```sh
  git tag v0.2.0 && git push origin v0.2.0
  ```

`.github/workflows/release.yml` then runs [GoReleaser](https://goreleaser.com) (`.goreleaser.yaml`) on
a Mac runner. It builds the macOS binaries natively and cross-compiles the Linux ones with zig, names
and checksums the archives, writes the changelog from the commits since the last tag, creates the
GitHub release, and commits the updated cask to the Homebrew tap,
[AlexsJones/homebrew-narsil](https://github.com/AlexsJones/homebrew-narsil). `narsil --version` reports
the tag, whatever `Cargo.toml` says.

An archive holds two things. `narsil` is the daemon, the TUI and the command line, built without the
`desktop` feature, so it links no desktop library and runs on a server. Beside it is the
[desktop application](desktop.md), the same program built with the feature:

- **On a Mac** it is `narsil.app`. GoReleaser builds `narsil-desktop` for each kind of Mac and
  `desktop/macos-app.sh` makes the bundle round it (`desktop/Info.plist`, the icon, the program),
  signed for whoever runs it and not with a developer certificate. The cask puts it in
  `/Applications`, and `narsil ui` starts the program inside it.
- **On Linux** it is `narsil-desktop`. It links WebKitGTK, which cannot be cross-compiled against
  from a Mac, so the workflow's `linux-desktop` job builds it on Ubuntu for each architecture first
  and hands it to GoReleaser in `prebuilt/linux_amd64` and `prebuilt/linux_arm64`. The cask links
  it beside `narsil`, which starts it for `narsil ui`; it lists itself among the desktop's
  applications when it is first opened.

- **A rehearsal**: run the workflow by hand with *publish* unticked (`gh workflow run release.yml`). Everything is built and
  packaged and kept as an artifact of the run; nothing is published.
- **Locally**: `goreleaser release --snapshot --clean`, with zig and cargo-zigbuild installed
  (`brew install cargo-zigbuild`). The macOS builds need a Mac, and the Linux archives need a
  `narsil-desktop` in each of `prebuilt/linux_amd64` and `prebuilt/linux_arm64` (from a Linux
  machine: `cargo build --release --features desktop --bin narsil-desktop`).
- **Before a tag**: rehearse on the commit to be tagged. The tagged run builds the desktop
  application for both kinds of Mac and both Linux architectures before it makes any archive, so
  a break in any of them stops the whole release, the terminal program's with it. Only the
  job that publishes can write to the repository; the Linux builds are given a token that reads.
- **The tap** is written with a deploy key that can push to that repository and nothing else. Its
  private half is the `HOMEBREW_TAP_DEPLOY_KEY` secret of this repository.
- `.github/workflows/ci.yml` builds and tests every push and pull request on Linux, and on macOS
  for information.
