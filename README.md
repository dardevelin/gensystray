<div align="center">
  <img src="assets/v3/app/gensystray-128.png" width="96" alt="GenSysTray" />
  <h1>GenSysTray</h1>
  <p>Your scripts, one click away. Tray menus, live status items and file lists from one config file, for Linux and macOS.</p>

  <a href="https://github.com/dardevelin/gensystray/releases"><img src="https://img.shields.io/github/v/release/dardevelin/gensystray?include_prereleases&color=%231D9E75&label=release" alt="Release"/></a>
  <a href="https://github.com/dardevelin/gensystray/actions/workflows/rust.yml"><img src="https://github.com/dardevelin/gensystray/actions/workflows/rust.yml/badge.svg?branch=rustify" alt="CI"/></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPLv3-blue.svg" alt="License"/></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-lightgrey" alt="Platform"/>
</div>

---

> **This branch is gensystray 3, a rewrite in Rust, published as a pre-release for testing.**
> Your v2 config keeps working, and you can [try v3 without installing it](#try-it-without-installing).
> The stable version is still [2.6.0](https://github.com/dardevelin/gensystray/releases/tag/v2.6.0)
> on `master`. Please [report](#report-a-problem) anything that does not work for you, especially
> from Linux desktops.

**Contents:** [What it does](#what-it-does) ·
[Try it without installing](#try-it-without-installing) · [Install](#install) ·
[First start](#first-start) · [Trays](#trays) · [Documentation](#documentation) ·
[What is new in 3](#what-is-new-in-3) · [Report a problem](#report-a-problem) ·
[Contributing](#contributing) · [License](#license)

## What it does

GenSysTray sits in the system tray or menu bar. Click it to get a menu of your commands and
scripts, status lines that keep themselves up to date, and lists of files or command output, all
written in one plain-text file. Save the file and the menu changes.

```hcl
section "Services" {
  expanded = true
  item "Web server" {
    live {
      refresh      = "5s"
      update_label = "systemctl is-active nginx"
      on output "active"   { tray_icon = "network-transmit-receive" }
      on output "inactive" { notify = "nginx stopped" }
    }
    command = "systemctl restart nginx"
  }
}

section "Notes" {
  populate { pattern = "~/notes/**/*.md"  watch = true }   # click a file to open it
}

item "Lock screen" { command = "loginctl lock-session" }
```

## Try it without installing

You can run v3 from a folder, next to an installed gensystray 2, and delete the folder when you
are done. v3 reads your config but does not change it.

**Linux:** download the tarball for your machine from the
[release page](https://github.com/dardevelin/gensystray/releases/tag/v3.0.0-alpha.4)
(`x86_64` or `aarch64`), then:

```sh
mkdir ~/gensystray-try
tar -xzf gensystray-3.0.0-alpha.4-x86_64-linux.tar.gz -C ~/gensystray-try --strip-components=1
cd ~/gensystray-try

./bin/gensystray check        # what v3 thinks of your current config
./bin/gensystray migrate      # what v3 does differently for your config (prints only)
```

To see it in the tray, quit gensystray 2 first (its **Exit** menu entry), so you don't get two
icons. Then:

```sh
./bin/gensystray                                                    # your config; Ctrl+C stops it
./bin/gensystray --config share/doc/gensystray/examples/v3_features.cfg    # or a demo config
./bin/gensystray --backend log --config FILE                        # no tray: prints the menu as text
```

To go back, stop v3 and start gensystray 2 as usual. To remove v3, delete `~/gensystray-try`.

v3 writes only two things outside that folder:

- If you have no config yet, it writes a starter config to `~/.config/gensystray/gensystray.cfg`.
- It keeps temporary files, such as script bodies, in a private runtime folder that the system
  clears.

**macOS:** download `GenSysTray-3.0.0-alpha.4-macos.zip` from the
[release page](https://github.com/dardevelin/gensystray/releases/tag/v3.0.0-alpha.4), unzip it
and open `GenSysTray.app` (macOS 11 or newer; signed and notarized).

**From source on any system:**

```sh
git clone -b rustify https://github.com/dardevelin/gensystray && cd gensystray
cargo run --release -- check  # Rust 1.88 or newer; on Linux also GTK 3 headers (libgtk-3-dev / gtk3)
cargo run --release           # runs the tray with your config
```

## Install

### Arch Linux

Download `gensystray-3.0.0alpha4-1-x86_64.pkg.tar.zst` from the
[release page](https://github.com/dardevelin/gensystray/releases/tag/v3.0.0-alpha.4), then:

```sh
sudo pacman -U gensystray-3.0.0alpha4-1-x86_64.pkg.tar.zst
```

The package replaces an installed gensystray 2. To go back, reinstall 2.6.0 from the AUR.

To build the package yourself, download the release's `PKGBUILD` and `gensystray.install` into an
empty folder and run `makepkg -si`.

### Other Linux distributions

Extract the tarball into `/usr/local`:

```sh
sudo tar -xzf gensystray-3.0.0-alpha.4-x86_64-linux.tar.gz -C /usr/local --strip-components=1
```

The binaries need glibc 2.35 or newer. You need GTK 3 only for X11 trays such as i3's (see
[Trays](#trays)).

### From source

```sh
cargo build --release
sh packaging/linux/install-tree.sh target/release "" /usr/local   # Linux: installs the same files as the packages
```

On macOS, move `GenSysTray.app` from the release page to Applications, or copy
`target/release/gensystray` to a folder on your `PATH`. `packaging/macos/app.sh` builds, signs
and notarizes the app (see [packaging/macos](packaging/macos/README.md)).

## First start

Run `gensystray`. If you have no config yet, it writes a commented starter config to
`~/.config/gensystray/gensystray.cfg` and shows it in the tray. Edit that file; the menu changes
when you save.

```sh
gensystray check        # explains every problem in your config, with line, column and a hint
gensystray migrate      # shows what a v2 config needs for v3 (your file is not touched)
```

A broken config never takes the tray away: the menu shows the error at the top, with an entry that
opens the file, and keeps the last working menu below it.

### Start it at login

- **Desktops with systemd** (KDE Plasma, GNOME and others): `systemctl --user enable --now gensystray`
- **i3 or sway:** add `exec gensystray` to your config
- **Others:** add `gensystray` to your desktop's autostart, or `~/.config/autostart/`

Commands start with the environment of your login shell, so the `PATH` from your `.zshrc`,
`.bashrc` or fish config works and you don't need full paths. Set `tray { login_env = false }` to
turn that off, or `login_env = "/bin/bash"` to read another shell. See
[`tray` options](docs/CONFIG.md#tray).

## Trays

| Desktop | How gensystray shows | Needs |
|---|---|---|
| KDE Plasma, waybar, GNOME with the AppIndicator extension | StatusNotifierItem (D-Bus) | nothing extra |
| i3, XFCE, LXQt, other X11 trays | XEmbed, through the `gensystray-xembed` helper | GTK 3 |
| macOS | native menu bar item | nothing extra |

On KDE and waybar a left click opens gensystray's own menu, drawn by the same
`gensystray-xembed` helper, so charts show in the menu there too (on Wayland it also needs
`gtk-layer-shell`). A right click opens the desktop's menu, text only. Without the helper, and on
GNOME, the desktop's menu shows. `popup = false` in `tray` keeps the desktop's menu.

gensystray picks the right one by itself. If it picks wrong, start it with `--backend sni` or
`--backend xembed`, and please tell me which desktop you use.

## Documentation

- [Configuration reference](docs/CONFIG.md): every option, with examples
- [Moving from v2](docs/MIGRATING.md): what changed and how `gensystray migrate` helps
- [Examples](examples/): one small config per feature; `gensystray check examples/<file>` explains each
- [Release notes](docs/release-notes/v3.0.0-alpha.4.md)
- [Design notes](docs/rewrite/DESIGN.md) and [how it runs](docs/rewrite/EXECUTION.md), for contributors

## What is new in 3

- **Safer commands.** Values from files and command output reach commands as environment
  variables, so the shell never reads them as code (unless your command runs them on purpose,
  for example `command = "{filepath}"` in a scripts folder). A command that hangs is stopped after its
  timeout. One misbehaving script cannot freeze the menu.
- **Clear errors.** `gensystray check` names the line and column and says how to fix it; a broken
  config shows in the menu instead of an empty tray.
- **Lists that stay current.** `populate` lists files (`**` and `{a,b}` patterns, folders as
  submenus) or the lines of a command or file, and updates when they change.
- **Smarter live items.** `on exit`, `on output`, `on timeout` and `on error` blocks, a choice
  of what to show when a command fails, notifications, and an icon that follows the state.
- **Charts and streams.** A `chart` draws a live item's numbers as the tray icon and in the menu (CPU, GPU,
  network), and a `stream` keeps one command running and takes each line it prints, for monitors
  that print a value every second ([examples/charts.cfg](examples/charts.cfg)). `sample` gives a
  chart its own clock, for an even time axis ([examples/chart_clock.cfg](examples/chart_clock.cfg)).
- **Small and quick.** One native binary, no runtime; it does nothing while the menu is closed
  and nothing is due.

The full list, with the bugs from v2 that are fixed, is in the
[release notes](docs/release-notes/v3.0.0-alpha.4.md).

## Updates

Once a day gensystray asks GitHub whether a newer version is out. When one is, the menu shows
**Update available**, with a link to the release notes and, when gensystray can tell how you
installed it, the command that upgrades it (for example `brew upgrade --cask gensystray@alpha`).

The request goes to `api.github.com` with `curl`. It sends gensystray's version as its user agent
and nothing else, but GitHub sees your IP address, as with any request. gensystray keeps the list
of released versions and the time of the check in a cache file, so a restart does not ask again.

Turn it off with `tray { update_check = false }` or the environment variable
`GENSYSTRAY_NO_UPDATE_CHECK` (any value). [CONFIG.md](docs/CONFIG.md) has the details.

## Report a problem

Open an [issue](https://github.com/dardevelin/gensystray/issues) with:

1. `gensystray --version`, your distribution and desktop (for example "Arch, i3 4.24").
2. What you expected and what happened.
3. The output of `gensystray check`, and of `gensystray` started from a terminal (it logs to
   stderr).

Ideas and questions are welcome as issues too.

## Contributing

Contributions are welcome: bug reports, tests on your desktop, docs fixes and code.
[CONTRIBUTING.md](CONTRIBUTING.md) explains how to build, test and send a change. In short:

```sh
cargo test --workspace                                   # all tests, no display needed
cargo clippy --workspace --all-targets -- -D warnings    # must be clean
cargo fmt --all
```

| Folder | What it holds |
|---|---|
| [`crates/gensystray`](crates/gensystray) | the program: command line, startup, wiring |
| [`crates/gensystray-config`](crates/gensystray-config) | config parser, error messages, v2 compatibility, `migrate` |
| [`crates/gensystray-core`](crates/gensystray-core) | the pure core: state, events, effects, menu building (no I/O) |
| [`crates/gensystray-platform`](crates/gensystray-platform) | processes, file watching, notifications, trays (StatusNotifierItem, macOS) |
| [`crates/gensystray-xembed`](crates/gensystray-xembed) | small GTK 3 helper for X11 trays |
| [`docs`](docs) | user docs; [`docs/rewrite`](docs/rewrite) has the design notes |
| [`examples`](examples) | one config per feature, all checked in CI |
| [`packaging`](packaging) | Arch PKGBUILD, systemd unit, desktop entry, install layout |
| [`proofs`](proofs) | Lean proof of the shell quoting in the `in_terminal` script |
| [`debug/rust`](debug/rust) | Linux containers that test the trays on a virtual X server and D-Bus |
| [`legacy/v2`](legacy/v2) | the C code of gensystray 2, kept for reference until v3 is stable |

## License

GPLv3, no later option. See [LICENSE](LICENSE) or https://www.gnu.org/licenses/gpl-3.0.txt

**Why no later option?** I can't agree to a license that doesn't exist yet.

## FAQ

**Why a Generic System Tray Icon?**
Sometimes you run scripts so often that a single click is better than opening a terminal every time.

**Can I keep using v2?** Yes. 2.6.0 stays available on `master`, in the AUR and on the release
page until v3 is stable.
