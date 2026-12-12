<div align="center">
  <img src="assets/v3/app/gensystray-128.png" width="96" alt="GenSysTray" />
  <h1>GenSysTray</h1>
  <p>Your scripts, one click away. Tray menus, live status items and file lists from one config file, for Linux and macOS.</p>

  <a href="https://github.com/dardevelin/gensystray/releases"><img src="https://img.shields.io/github/v/release/dardevelin/gensystray?include_prereleases&color=%231D9E75&label=release" alt="Release"/></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPLv3-blue.svg" alt="License"/></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-lightgrey" alt="Platform"/>
</div>

---

> **This branch is gensystray 3, a rewrite in Rust, published as a pre-release for testing.**
> Your v2 config keeps working. The stable version is still
> [2.6.0](https://github.com/dardevelin/gensystray/releases/tag/v2.6.0) on `master`.
> Please [report](#feedback) anything that does not work for you, especially from Linux desktops.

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

## Install

### Arch Linux

Download `gensystray-3.0.0alpha1-1-x86_64.pkg.tar.zst` from the
[release page](https://github.com/dardevelin/gensystray/releases/tag/v3.0.0-alpha.1), then:

```sh
sudo pacman -U gensystray-3.0.0alpha1-1-x86_64.pkg.tar.zst
```

To build it yourself, download the release's `PKGBUILD` into an empty folder and run
`makepkg -si`. The package replaces an installed gensystray 2.

### Other Linux distributions

Download `gensystray-3.0.0-alpha.1-x86_64-linux.tar.gz` (or `aarch64`) and extract it into
`/usr/local`:

```sh
sudo tar -xzf gensystray-3.0.0-alpha.1-x86_64-linux.tar.gz -C /usr/local --strip-components=1
```

You need GTK 3 only for X11 trays such as i3's (see [Trays](#trays)). The binaries need glibc 2.35
or newer.

### From source (Linux and macOS)

```sh
cargo build --release      # Rust 1.88 or newer; on Linux also GTK 3 headers (libgtk-3-dev / gtk3)
sh packaging/linux/install-tree.sh target/release "" /usr/local    # Linux: installs the same files as the packages
```

On macOS, copy `target/release/gensystray` somewhere on your `PATH`. A signed macOS download will
come with a later pre-release.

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

- **Desktops with systemd** (KDE, GNOME and others): `systemctl --user enable --now gensystray`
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

gensystray picks the right one by itself. If it picks wrong, start it with
`--backend sni` or `--backend xembed`, and please tell me which desktop you use.

## Documentation

- [Configuration reference](docs/CONFIG.md): every option, with examples
- [Moving from v2](docs/MIGRATING.md): what changed and how `gensystray migrate` helps
- [Examples](examples/): one small config per feature; `gensystray check examples/<file>` explains each
- [Release notes](docs/release-notes/v3.0.0-alpha.1.md)

## What is new in 3

- **Safer commands.** Values from files and command output are always quoted for the shell. A
  command that hangs is stopped after its timeout. One misbehaving script cannot freeze the menu.
- **Clear errors.** `gensystray check` names the line and column and says how to fix it; a broken
  config shows in the menu instead of an empty tray.
- **Lists that stay current.** `populate` lists files (`**` and `{a,b}` patterns, folders as
  submenus) or the lines of a command or file, and updates when they change.
- **Smarter live items.** `on exit`, `on output`, `on timeout` and `on error` blocks, a choice
  of what to show when a command fails, notifications, and an icon that follows the state.
- **Small and quick.** One native binary, no runtime; it does nothing while the menu is closed
  and nothing is due.

The full list, with the bugs from v2 that are fixed, is in the
[release notes](docs/release-notes/v3.0.0-alpha.1.md).

## Feedback

Open an [issue](https://github.com/dardevelin/gensystray/issues) with:

1. `gensystray --version`, your distribution and desktop (for example "Arch, i3 4.24").
2. What you expected and what happened.
3. The output of `gensystray check`, and of `gensystray` started from a terminal (it logs to
   stderr).

## License

GPLv3, no later option. See [LICENSE](LICENSE) or https://www.gnu.org/licenses/gpl-3.0.txt

**Why no later option?** I can't agree to a license that doesn't exist yet.

## FAQ

**Why a Generic System Tray Icon?**
Sometimes you run scripts so often that a single click is better than opening a terminal every time.
