# Contributing to gensystray

Thank you for helping. Bug reports, tests on your desktop, docs fixes and code are all welcome.

## Report a bug or an idea

Open an [issue](https://github.com/dardevelin/gensystray/issues). For a bug, include
`gensystray --version`, your distribution and desktop, what you expected, what happened, and the
output of `gensystray` started from a terminal. A small config that shows the problem helps most.

## Build and test

You need Rust 1.88 or newer. On Linux you also need the GTK 3 headers (`gtk3` on Arch,
`libgtk-3-dev` on Debian and Ubuntu) for the X11 tray helper.

```sh
cargo build                                              # debug build: target/debug/gensystray
cargo test --workspace                                   # all tests; no display needed
cargo clippy --workspace --all-targets -- -D warnings    # must be clean
cargo fmt --all                                          # formatting
```

Try a config without a tray: `cargo run -- --backend log --config examples/v3_features.cfg`
prints the menu as text and reads commands such as `click Section > Entry` on stdin.

To test the real trays on Linux from any machine, use the containers in [`debug/rust`](debug/rust):
`./debug/rust/build.sh`, then `./debug/rust/run.sh`. They start a virtual X server with an XEmbed
tray and a D-Bus StatusNotifierItem host, and check both.

## How the code is organised

The core is a pure state machine: `State::on_event(now, event)` returns a list of effects (run this
command, show this menu, watch this folder). It does no I/O, so tests drive it with plain events
and check the effects. The platform crate carries out the effects and turns what happens (a
process exits, a file changes, a click) back into events. [docs/rewrite/DESIGN.md](docs/rewrite/DESIGN.md)
and [docs/rewrite/EXECUTION.md](docs/rewrite/EXECUTION.md) explain it with diagrams.

Where to make a change:

- New config key: `crates/gensystray-config` (parse it in `lower/`, add it to the known keys in
  `lower/keys.rs`, test it in `lower/tests.rs`), then document it in [docs/CONFIG.md](docs/CONFIG.md).
- New behaviour: `crates/gensystray-core/src/state/`, with a test in `state/tests/`. The random
  event tests in `state/tests/model.rs` check the core's invariants after every event.
- New platform work (processes, files, trays): `crates/gensystray-platform`.

## Send a change

1. Fork the repository and branch from `rustify` (v3 work happens there until v3 is stable).
2. Keep each pull request to one change, with tests for new behaviour.
3. Run the three commands above; CI runs the same checks on Linux and macOS.
4. Write commit messages with a conventional prefix: `feat:`, `fix:`, `docs:`, `build:`, `test:`,
   `refactor:`, `security:`.
5. New source files carry the license header:

   ```rust
   // SPDX-License-Identifier: GPL-3.0-only
   // Copyright (C) 2016 - 2026  Darcy Bras da Silva
   ```

By contributing you agree that your contribution is licensed under the GPL-3.0-only license of
this project.

## gensystray 2

The C code of version 2 is in [`legacy/v2`](legacy/v2), unchanged, for reference. Fixes for v2 go
to the `master` branch.
