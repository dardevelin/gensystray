# gensystray 3 configuration reference

The config file is `--config FILE`, else `$GENSYSTRAY_PATH`, else
`$XDG_CONFIG_HOME/gensystray/gensystray.cfg`, else `~/.config/gensystray/gensystray.cfg`. If the
default file does not exist, gensystray writes a small starter config there and opens with it.

Check a file at any time with `gensystray check FILE`. It lists every problem with its line, a
caret and a hint. While gensystray runs, saving the file reloads it. If the new version has an
error, the tray keeps the last good config, shows the error icon, and lists the error at the top
of the menu with an **Open config file** entry. For 60 seconds after a reload, **Undo last config
change** runs the previous version again. It does not change the file: the next save loads the
file as it is. Warnings (for example a misspelt key) appear in a
**⚠ N config warnings** submenu.

The config file may be a symlink (for example into a dotfiles repository). Saving the target
reloads it, and so does pointing the link at another file; relative paths then follow the new
target's folder. Only the link itself and its final target are watched: in a chain such as
`gensystray.cfg -> current/gensystray.cfg` where `current` is itself a link, pointing `current`
somewhere else is not seen until the next save of the file.

A v2 config works as it is. `gensystray migrate FILE` shows the few changes v3 suggests (see
[MIGRATING.md](../MIGRATING.md)).

## Syntax

```
key = "string"          # strings in double quotes; a raw newline inside is an error
key = 42                # numbers and booleans (true/false, yes/no, on/off) unquoted
key = ["a", "b"]        # arrays
block { ... }           # blocks; `item "Name" { ... }` gives a block a name
# comment   // comment   /* comment */
script = <<EOD
several lines
EOD
```

Durations are strings: `"500ms"`, `"10s"`, `"5m"`, `"1h"`. They are clamped to the range 100 ms
to 24 h.

**Commands.** Most keys that run something accept three forms:

| Form | Example | Runs as |
|---|---|---|
| string | `"df -h / \| tail -1"` | `$SHELL -c` (or `/bin/sh` when a placeholder is used: `${NAME}` is POSIX syntax that fish and csh do not share) |
| array | `["code", "{filepath}"]` | the program directly, no shell. A program path starting with `~/` is expanded; arguments stay as written |
| heredoc with `#!` | `<<EOD`, then `#!/usr/bin/env python3` and the body, then `EOD` | that interpreter, from a private 0700 file |

A command string must be quoted. An unquoted number or boolean is an error.

## Placeholders

Placeholders stand for values: a file name, a line of output, an emit value. In an array command
the placeholder is replaced by the value. In a shell string the value is never pasted into the
command: gensystray writes a reference to the matching environment variable instead
(`{filepath}` becomes `"$GST_FILEPATH"`) and gives the value to the command in its environment.
The value is never part of the script's text, so the shell never parses it as shell syntax: a file
named `it's; rm -rf ~` stays one plain argument, unquoted, inside `'...'` or `"..."`, inside
`$(...)` or backticks, or in a heredoc.

**Where a shell reads a value again.** A shell still evaluates a value in a few places: as
arithmetic, as a variable name, or as code. bash (which is `/bin/sh` on Arch and macOS), mksh and
zsh do this, and a value such as `a[$(command)]` then runs that command. dash, busybox and ksh93
are safe in most of these places, but a config has to work under every one. So gensystray refuses
a placeholder, with an error at load, in these places:

- arithmetic: `$((...))`, `((...))`, `$[...]`, quoted or not, and the commands inside them;
- `${...}`, except as a default or alternative value (`${X:-{value}}`, `:=`, `:?`, `:+`). In the
  other forms (`${v:{value}}`, `${v#{value}}`, `${a[{value}]}`) the shell evaluates the value or
  uses it as a pattern;
- an array subscript or an array assignment: `a[{value}]=1`, `a=({value})`;
- backticks that contain a backslash (write `$(...)` instead);
- an argument of a builtin that evaluates it: `let`, `eval`, `trap`, `alias`, `exit`, `return`,
  `shift`, `break`, `continue`, `ulimit`, `enable` (bash's `enable -f` loads code from a file), and
  `test`, `[` or `[[` with `-eq`, `-ne`, `-lt`, `-le`, `-gt`, `-ge`, `-v` or `-R`;
- a variable name: `read`, `unset`, `mapfile`, `getopts`, `printf -v`, `print -v` (zsh),
  `wait -p` (bash 5.1), or `declare`, `typeset`, `local`, `export`, `readonly` other than after
  `NAME=` (`local x={value}` and `export NAME={value}` are fine; with an option such as `-i` they
  are refused too);
- a command nested more than 64 levels deep in `$(...)`, `${...}` and `(...)`.

These builtins are found behind the words that run the next command: `command`, `builtin`, `exec`,
`time` (with its options: `time -p eval {value}` is refused), `coproc` (also `coproc NAME { ... }`)
and zsh's `noglob`, `nocorrect` and `-`.

These rules cover the forms that are known to evaluate a value. They cannot follow what your
command does with a variable. A value also runs where your command asks for it:

- as the command name (`command = "{filepath}"` runs the clicked file, which is what a scripts
  folder wants);
- through a variable that the command evaluates: `x={value}; echo $((x))`, `${!x}`;
- in a numeric `printf` argument under zsh or ksh93 (`printf %d {value}`);
- through another shell: `sh -c "$GST_VALUE"`, `ssh host ...`, `su -c`;
- as an option: a file named `-rf`, or output that starts with `-`, is an option to the command
  that gets it. `{filepath}` of a glob is always absolute; for the others write `--` before them,
  as in `["open", "--", "{filename}"]` or `rm -- {value}`.

Check that a value is a number before you compute with it:

```sh
case $GST_VALUE in ''|*[!0-9]*) exit 1;; esac
echo $(( GST_VALUE + 1 ))
```

The quotes around the reference keep the value one word: `ls {dir}`, `ls '{dir}'` and
`ls "{dir}"` all pass the folder as one argument. Write `\{value}` (outside quotes) for the literal
text `{value}`. Two forms are errors, because the variable would not expand there: a placeholder
right after a backslash inside `"..."`, and a placeholder in a heredoc with a quoted delimiter
(`<<'END'`). A command never sees a `GST_*` variable from gensystray's own environment or your
profile, only the values of its own context.

| Where | Placeholders (environment variable) |
|---|---|
| glob `populate` item, `open_with`, `on watch-*` | `{filepath}` (`GST_FILEPATH`), `{filename}` (`GST_FILENAME`), `{name}` = file name without its last extension (`GST_NAME`), `{dir}` = parent folder (`GST_DIR`) |
| command or lines `populate` item | `{label}` (`GST_LABEL`), `{value}` (`GST_VALUE`) |
| `on emit` | `{value}` (`GST_VALUE`) |
| anywhere else | none |

**Text from data shows as text.** Labels, tooltips and chart texts made from command output, files
or file names lose their control characters (a tab or line break becomes a space; a tooltip keeps
its lines), and the characters that reorder text (U+202A to U+202E, U+2066 to U+2069): a file named
`invoice\u202Efdp.sh` shows as `invoicefdp.sh`, not as `invoicehs.pdf`. Right-to-left text and its
marks stay. On Linux the tooltip and a notification's body are escaped for the panel and the
notification server, so `<b>` from a command shows as `<b>`. A file name that is not UTF-8 is
left out of a `populate` list: it could not be shown, or given back to a command, as it is.

Every command also gets `GST_INSTANCE` in a multi-instance config. A known placeholder used where
it has no value is an error. A `{word}` that looks like a misspelt placeholder is a warning with a
suggestion. Any other `{...}` text stays as written, so `awk '{print $1}'` and
`docker ps --format '{{.Names}}'` work.

## `tray`

| Key | Default | Meaning |
|---|---|---|
| `icon` | built-in icon | A file (`/abs`, `./relative to the config`, `~/…`), an icon-theme name (Linux) or an SF Symbol name (macOS). `"gensystray"` is always the built-in icon |
| `error_icon` | built-in | Shown while the config has an error |
| `tooltip` | none | Hover text |
| `exit_label` | `"Exit"` | Text of the last menu entry |
| `open_config` | `false` | `true` adds an **Open config** entry above Exit; a string such as `"Edit config"` adds it with that text. It opens the config file with the `open_with` rule that matches the file's name, else the default application (on macOS, the default text editor when no application opens `.cfg` files) |
| `update_check` | `true` | Once a day, ask GitHub whether a newer gensystray is out, and show **Update available: VERSION** with a link to its release notes. A prerelease build is offered every newer version; a release build only newer releases. On macOS a release is offered once its macOS app is attached. The entry also shows the upgrade command when the running gensystray is the one Homebrew installed (`brew upgrade --cask …`) or the AUR package `gensystray-alpha` installed (`/usr/bin/gensystray`). The request goes to `api.github.com` with `curl` and sends gensystray's version as its user agent; GitHub sees your IP address. The released versions and the time of the check are kept in `~/Library/Caches/com.dbrasdasilva.gensystray/releases` (macOS) or `$XDG_CACHE_HOME/gensystray/releases` (default `~/.cache/gensystray/releases`), so a restart does not ask again. The check runs while any instance has `update_check = true`, and only after the config loads without errors; an instance with `false` does not show the entry. The environment variable `GENSYSTRAY_NO_UPDATE_CHECK` (any value) and `--backend log` turn it off |
| `history` | off | A file; one line per click (`instance<TAB>entry`) |
| `history_limit` | `100` | Lines kept in `history` |
| `open_with { pattern = command }` | system opener | How files and folders open when their entry has no command. Patterns match the file name (`"*.md"`, `"*.{jpg,png}"`); `"*/"` matches folders. The first match wins. A command without `{filepath}` gets the path as its last argument. With no match: `open` (macOS) or `xdg-open` (Linux) |
| `terminal` | auto | The command for `in_terminal = true`, for example `["kitty", "-e"]`. Auto: `$TERMINAL -e`, else the first of foot, kitty, alacritty, wezterm, gnome-terminal, konsole, xfce4-terminal, xterm; on macOS Terminal.app |
| `login_env` | `true` | The environment commands start with. `true`: your login shell's (`$SHELL`), so `PATH` and variables from `.zshrc`, `.bashrc`, `.profile` or fish's config work and commands need no full paths. `"/bin/bash"` (full path, `~` allowed): that shell's instead, for example when your login shell is fish but your setup lives in `.bashrc`. `false`: gensystray's own environment, as the desktop or launchd started it. The shell runs once, in the background when the config loads (`-l -i -c`, at most 5 s); a command that starts before it answers waits for it, at most 8 s, and the menu never waits. The log shows the `PATH` it gave; if it fails, the log says why and commands get gensystray's own environment. `path` and `env` apply on top. Each instance's `tray` block can set it differently |
| `path` | none | Folders put in front of `PATH` for every command (`~` allowed). On macOS `/opt/homebrew/bin` and `/usr/local/bin` are also added when present |
| `env { NAME = "value" }` | none | Extra environment for every command |
| `max_emit_depth` | `16` (at most 256) | Bound on `emit` chains (cycles are rejected at load time). Separately, one click or event delivers at most 256 signals: a graph where signals fan out and join again is cut there, with a message in the log |
| `backend` | `"auto"` | Linux: `"sni"` (KDE, GNOME with the AppIndicator extension, waybar) or `"xembed"` (i3, older panels). Auto picks SNI on Wayland. On X11 it waits up to 5 s for an SNI host, then uses XEmbed |
| `popup` | `true` | Linux, StatusNotifierItem trays (KDE, waybar): a left click opens gensystray's own menu, which shows charts, instead of the desktop's menu, which shows text only. A right click still opens the desktop's menu. It needs the `gensystray-xembed` helper, and on Wayland `gtk-layer-shell` and a compositor that supports it (KDE, sway, Hyprland; not GNOME); without them the desktop's menu shows. `false` always uses the desktop's menu. Read when gensystray starts, from the first instance |

## `item "Name"`

| Key | Meaning |
|---|---|
| `command` | Runs on click: a command, or an array of commands |
| `in_terminal` | `true`: run inside a terminal (see `tray.terminal`) |
| `notify` | A desktop notification on click |
| `emit { signal = "name" value = "text" }` | Sends a signal (see `on emit`) |
| `live { ... }` | Makes the label (and optionally the icon or tooltip) follow a command or file |
| `order` | A number; lower comes first when the section is sorted |
| `key` | One letter or digit, such as `"d"`: pressing it while the menu is open runs the item, as a click would. It shows beside the entry (or beside the chart that stands for it). Upper case is read as lower case. Two items in one menu or submenu with the same key: the first keeps it, with a warning. A key works only while the menu is open; it is not a global shortcut |
| `separator` | `true`, `"top"`, `"bottom"` or `"both"`: this entry is a separator, and its name is a header |
| `show_label` | For separators: show the name as a header |

An item without `command`, `emit`, `notify` or `live` gets a warning, because clicking it does
nothing.

## `live { ... }`

| Key | Default | Meaning |
|---|---|---|
| `update_label` | | A command; the first line of its output becomes the label |
| `stream` | | A command that keeps running; each line it prints becomes the label, as if `update_label` had printed it (`on` blocks and charts see every line). When it ends, it starts again at the next `refresh` (default `"5s"`). gensystray takes at most 10 lines a second from a stream, always the latest; at most 32 streams run at once |
| `request { }` | | Asks a web API; the answer, or the values picked from its JSON, becomes the label. See below |
| `lua` | | A Lua script that returns the label; it may ask web APIs and read JSON. See below |
| `chart { }` | | Draws the label's numbers over time; see below |
| `label_file` | | A file; its first line becomes the label, re-read when it changes (no polling). Only a regular file is read (through links): a FIFO or a device is an error |
| `data_file` | | A file of measurements, one line each, newest last, such as a log that a script appends to. The label is its last line, and the `chart` shows its last `points` lines: a window that moves as the file grows. Re-read when it changes (no polling); only its last 64 KiB are read. Only a regular file is read, as for `label_file` |
| `update_tray_icon` / `update_tooltip` | | A command whose output sets the tray icon or tooltip |
| `command` | | Runs on every refresh; output not used |
| `refresh` | required, unless `label_file`, `data_file` or `stream` is set | How often, for example `"30s"` |
| `timeout` | `"30s"` | A run that takes longer is stopped (see `on timeout`) |
| `refresh_on` | none | `["open"]`: also refresh when the menu opens. Waking from sleep always refreshes |
| `show_in_bar` | `false` | macOS: the label appears next to the icon in the menu bar. Linux: it appears in the tray title and tooltip |
| `on_error` | `"keep"` | When a run fails (non-zero exit, crash, timeout): `"keep"` the last good label, or `"show"` the output anyway |
| `signal_name` | the item name | The signal fired when the shown text changes (its `{value}` is the text) |
| `independent` | `false` | Accepted for v2 compatibility; every live item has its own schedule |
| `on exit N { }` | | Matches an exit code |
| `on output "text" { }` | | Matches when the output contains the text, whatever the exit code (as in v2: `systemctl is-active` prints `inactive` and exits 3) |
| `on timeout { }` | | Matches a run that timed out |
| `on error { }` | | Matches any failed run |

An `on` block may set `label` (the text to show), `command`, `notify`, `emit` and `tray_icon`
(switches the tray icon while the block matches, and switches it back after). The first matching
block wins. A block fires only when the match changes, not on every refresh, and also when the item
has no label yet (a first run that fails still runs its `on error` block). A failure that an `on`
block matches shows its output, if it printed any; other failures keep the last good label.

Use one label source in a `live` block: `update_label`, `stream`, `label_file`, `data_file`,
`request` or `lua`.

### `request { ... }`

Asks a web API without `curl`: gensystray sends the request itself, picks values out of the JSON
answer, and shows them as the label. `on` blocks, `on_error` and `chart` work as they do for
`update_label`: an HTTP status other than 2xx is the exit code (`on exit 404 { }`), and the body
is the output.

```
item "Stars" {
  live {
    refresh = "10m"
    request {
      url     = "https://api.github.com/repos/dardevelin/gensystray"
      headers { Authorization = "Bearer ${GITHUB_TOKEN}" }
      select  { stars = "stargazers_count"  issues = "open_issues_count" }
      label   = "★ {stars} · {issues} open"
    }
    on exit 404 { label = "no such repository" }
  }
}
```

| Key | Default | Meaning |
|---|---|---|
| `url` | required | `https://` only; `http://` only for this machine (`localhost`, `127.0.0.1`, `[::1]`) |
| `method` | `"GET"` | `GET`, `POST`, `PUT`, `PATCH` or `DELETE` |
| `headers { }` | | Header names and values |
| `body` | | The body of a `POST`, `PUT` or `PATCH` |
| `select { }` | | Names, each with a path into the JSON answer |
| `label` | | The label, with `{name}` for each selected value. Without `label`: the only selected value, or the first line of the answer |

A path is keys and positions: `main.temp`, `list.0.name`, `list[0].name`, `list[-1]` (the last
one), `["key.with.dots"]`, or `.` for the whole answer. A text value is shown as it is; a number,
`true` or `false` as written; a list or an object as JSON. A missing value, or an answer that is
not JSON, fails the run (see `on error` and `on_error`).

Secrets come from the environment, never from the config: `${NAME}` in `url`, a header value or
`body` is replaced, when the request is sent, by the variable `NAME` of the command's environment
(the login shell's, then `tray { env { } }`). A variable that is not set fails the run, and nothing
is sent. Only `${NAME}` is replaced; a `$` on its own stays as it is. Logs and messages show the URL
without its query and without the values.

Rules that keep a request safe:

- it runs at most once a second: a shorter `refresh` is raised to `"1s"`, with a warning;
- a redirect is followed at most 5 times; never from `https://` to `http://`, never from another
  machine to this one; the headers go only to the site that `url` names; a redirect that would send
  the body to another site is refused;
- an answer over 1 MiB fails the run; `timeout` (default `"30s"`) covers the whole exchange;
- certificates are checked against the system's trusted certificates;
- a value with a line break cannot become a header;
- this machine is reached only as `localhost`, `127.0.0.1` or `[::1]`: any other host, by its name
  or by what the name resolves to (`127.0.0.2`, `[::ffff:127.0.0.1]`, a DNS name that points to
  127.0.0.1), is refused. An IPv4 address is written as four numbers (`127.1` is refused), and a
  name under `.localhost` is refused;
- a redirect from a public address never goes to a local-network address (`10.x`, `172.16.x` to
  `172.31.x`, `192.168.x`, `100.64.x` to `100.127.x`, `169.254.x`, `fc00::/7`, `fe80::/10`), so a
  server on the internet cannot send a request to your router or to another machine of your
  network. A `url` may name a local-network address, and its redirects may stay on the network;
- no proxy is used: `HTTPS_PROXY`, `ALL_PROXY` and the others are not read, so a request goes only
  where `url` says.

### `lua = "..."`

For what a `request` cannot do (several requests, arithmetic, choices): a [Lua 5.4](https://www.lua.org/manual/5.4/)
script that returns the label, a string or a number, or a table with `label`.

```
item "Weather" {
  live {
    refresh = "15m"
    lua = <<LUA
local r = request{ url = "https://api.open-meteo.com/v1/forecast?latitude=38.7&longitude=-9.1&current=temperature_2m" }
if r.status ~= 200 then error("HTTP " .. r.status) end
local t = json.decode(r.body).current.temperature_2m
return { label = string.format("%.0f°C %s", t, t > 25 and "☀" or "☁") }
LUA
  }
}
```

| Function | Returns |
|---|---|
| `request{ url=, method=, headers={}, body= }` | `{ status=, body=, headers= }`, with header names in lowercase. Any status comes back; only a failure (a refused URL, no answer) raises an error. Same rules as `request { }`, at most 10 requests a run. `${NAME}` is not replaced: build the value with `env("NAME")` |
| `json.decode(text)` / `json.encode(value)` | A Lua value / JSON text. `null` becomes `nil`; lists start at 1 |
| `env("NAME")` | The variable from the command's environment, or `nil` |

The script runs in a process of its own, with the `string`, `table`, `math` and `utf8` libraries
only: it cannot read or write files, run programs, load other code, or use `os` and `io`. It may
use 32 MiB at most (`json.decode` reads at most 2 MiB of text; `json.encode` writes at most
200000 values and 4 MiB of text) and is stopped at its `timeout`, even inside `pcall`. An error stops the run
with the error's first line as its output (see `on error`). The error of a `request{}` in a script
names no URL, since a script often puts a token in it. It runs at most once a second, as a
`request` does.

### `chart { ... }`

A chart draws the numbers of each new label as one sample, and keeps the last `points` samples. A
number is a word that starts with one: `37`, `-2.5`, `37%` and `12.5MB/s` count (a unit after the
number is allowed), `core0` does not. Words are separated by spaces, tabs and commas. A line with
two numbers, such as `12 40`, draws two series. A failed run adds no sample, and neither does the
text of an `on` block's `label`.

| Key | Default | Meaning |
|---|---|---|
| `points` | `60` | Samples kept and drawn, 2 to 1000 |
| `sample` | none | The chart's own clock, for example `"250ms"` (100ms to 24h): one sample, the newest value, at each tick, so the samples are evenly spaced whatever the source does. See [A chart's own clock](#a-charts-own-clock) |
| `style` | `"line"` | How to draw it; see the table below |
| `min` / `max` | the samples | The bottom and top of the scale, for example `min = 0  max = 100` for a percentage. Without them the scale goes from 0 (or the lowest sample, when one is negative) to the highest sample (the highest sum for stacked styles). `meter` and `ring` go from 0 to 100 without them |
| `in_tray` | `true` | Draw the chart as the tray icon. One chart per instance can be in the tray. An `on` block's `tray_icon` (an alert) shows instead while it matches |
| `in_menu` | `true` | Also draw the chart in the menu, under the item's label, as a wide strip (a square for `ring`, `pie` and `donut`). It is redrawn while the menu is open. Shown on macOS, on i3 and other XEmbed trays, and on KDE and waybar in gensystray's own menu (`popup`); the desktop's own menu cannot show it |
| `label` | `"entry"` | Where the menu shows the item's label: `"entry"`, its usual clickable entry with the chart under it; `"above"` or `"below"`, as plain text by the chart, in one row (in the desktop's own menu, `popup = false`, as a line of text). A click on the chart, or on that row, runs the item's `command`, as a click on its entry does |
| `axes` | `true` | Label the menu chart's axes: the top and bottom of its scale at the left, and the window under it, such as `-5m` … `now` (counted in lines for a `data_file`: `-60` … `now`). Ring, pie and donut have none; a meter shows its scale under it |
| `x_label`, `y_label` | | Titles of the axes in the menu, such as `x_label = "time"` and `y_label = "°C"`: the first goes under the chart, the second above its scale |
| `color` | see the meaning | Without it, the tray icon has the platform's own color (on macOS the menu bar's, which follows light and dark mode; on Linux blue, `#3daee9`), and the menu chart uses a palette of 8 colors, one per series. `"native"`: the platform's color in the menu too. `"palette"`: the palette in the tray too. `"#rrggbb"`, or a list with one color per series: your own colors, in both places |

| Style | Draws | For example |
|---|---|---|
| `line` | Each series over time, with a dot on the newest value | CPU, temperature |
| `step` | A line that keeps each value until the next | Connections, queue length |
| `area` | A line over a fill that fades toward the bottom | Load |
| `stacked_area` | The series filled on top of each other; the top is their sum | CPU user, system and I/O |
| `bars` | The last 8 samples as bars, the series side by side | Requests per interval |
| `stacked_bars` | The last 8 samples as bars, the series on top of each other | |
| `mirror` | The first series above a middle line, the second below | Download and upload |
| `dots` | One dot per sample (best with few `points`) | Ping times |
| `heatmap` | One row per series and one cell per sample (the last 10); a higher value is a stronger cell | CPU cores over time |
| `meter` | The newest value of each series as a level in its own track | CPU cores, battery, disk |
| `ring` | The newest value of each series as a ring that fills clockwise, up to 3 rings | CPU, memory and disk |
| `pie` / `donut` | The newest values as shares of their sum | Disk space by kind |

The styles over time put the newest sample at the right. In the platform's color, series get full,
medium and light strength in turn; `meter`, `mirror` and `heatmap` draw every series at
full strength, because their series are apart.

The menu shows the item's label, with the chart under it (`in_menu`).

#### A chart's own clock

Without `sample`, a chart takes one sample for each new label: a `stream` that prints at uneven
times, or a file written at uneven times, gives an uneven time axis. With `sample = "250ms"`, the
chart keeps only the newest numbers and takes them as one sample every 250 ms:

- the window under the menu chart is `points` times `sample` (60 × 250 ms = the last 15 s);
- the chart redraws at most once a tick, however often the source writes;
- a tick with no new value repeats the last one; so does a tick after a failed run;
- the first value is a sample at once, and starts the clock;
- after a long gap (sleep), the clock takes one sample and starts again from then;
- with a `data_file`, only the newest line counts, as with `label_file`.

The label still changes as soon as a new value comes. `sample` is how often the chart draws;
`refresh` is still how often a command runs, so a `sample` shorter than `refresh` repeats values,
which shows how long each one held. See `examples/chart_clock.cfg`.

```
item "CPU" {
  live {
    update_label = "ps -A -o %cpu | awk '{s += $1} END {printf \"CPU %.0f%%\", s}'"
    refresh      = "2s"
    chart { min = 0  max = 100  style = "area" }
  }
}

item "GPU" {
  live {
    stream = "nvidia-smi --query-gpu=utilization.gpu --format=csv,noheader,nounits -l 1"
    chart { min = 0  max = 100 }
  }
}
```

Each item has at most one run at a time. A refresh that comes while the last run (including
`command`) is still going is skipped. A failure that no `on` block handles is logged once, with the
item name and the last line of the command's stderr, and logged again only when the message
changes. After a long gap (sleep), an item runs once and does not repeat the missed refreshes. A
reload keeps the label and schedule of every item that did not change; it stops the item's running
commands first, so two copies never run at once.

## `section "Name"`

| Key | Default | Meaning |
|---|---|---|
| `expanded` | `false` | `false`: a submenu. `true`: entries inline, with optional header and separator lines |
| `show_label` | `true` | With `expanded`, show the name as a header |
| `separators` | `true` | With `expanded`: `true`, `false`, `"top"`, `"bottom"`, `"both"`, `"none"` |
| `sort` | `"declared"` | `"name"`: natural order (`2` before `10`, case-insensitive). Sorting happens between separators, which stay in place |
| `order` | | Position among sections |
| `open_with { }` | | Like `tray.open_with`, for this section only; checked first |
| `hierarchy_expanded` | `false` | For `hierarchy = true` globs: folders as inline headers instead of submenus |
| `item "…" { }` | | Items, as above |
| `populate { }` | | Generated entries, below |
| `on watch-create` / `on watch-change` / `on watch-delete { }` | | Runs once per matching file event of a watched glob in this section, with the file's placeholders |
| `on emit "signal" { }` | | Runs when the signal is sent; `{value}` is its value. Names starting with `global.` reach every instance |

The commands of `on` blocks, `on watch-*` and `on emit` are never stopped, because they may start
an application. At most 16 of them count at once, and each instance has at most 64 alive at all;
more wait their turn, in order. A command stops counting when it ends or after 30 seconds. When an
instance's 64 are all still running, the log says so once, and its new commands wait until one ends;
other instances are not affected. Each instance has at most 256 waiting; a flood of file events
beyond that is dropped with one message in the log. A command that is waiting still runs after a
reload, unless its instance was removed.

At most 16 desktop notifications (`notify`) are shown in any 10 seconds, from all instances
together; more are dropped, and the log says how many.

## `populate { ... }`

Entries generated from files, from a command's output, or from the lines of a file. `from` may be
left out: `pattern` means glob, `file` means lines, and `command` means command.

| Key | Default | Meaning |
|---|---|---|
| `from` | inferred | `"glob"`, `"command"` or `"lines"` |
| `pattern` | | glob: `~/notes/*.md`. Wildcards may appear in any segment (`~/src/*/.git/HEAD`). `*`, `?` and `{a,b}` are supported; `**` matches any depth of subfolders but never enters dot folders. Dotfiles match only a pattern that starts with `.`. Braces expand to at most 256 alternatives and nest at most 16 deep; braces nested deeper stay literal |
| `type` | `"file"` | glob: `"file"`, `"dir"` or `"any"` |
| `watch` | `false` | glob: re-list when files change, and enable `on watch-*` |
| `depth` | `8` | glob: deepest level `**` goes into. On a pattern whose wildcards are all in its last part and that has no `**` (`~/notes/*.md`), a `depth` above 0 also searches subfolders, as v2 did: it means `~/notes/**/*.md` |
| `hierarchy` | `false` | glob: nest entries in submenus by folder |
| `command` | | command: one entry per output line. A `label<TAB>value` line splits into the two placeholders; otherwise both are the line |
| `refresh` | none | command: how often to run it again (it always runs at start and after a wake) |
| `refresh_on` | none | command: `["open"]` runs it when the menu opens |
| `timeout` | `"30s"` | command: stop a run that takes longer. A failed run keeps the previous entries |
| `file` | | lines: one entry per line of this file, re-read when it changes |
| `sort` | glob `"name"`, others `"none"` | `"name"` (natural), `"newest"`, `"oldest"` (globs only, by modification time), `"none"` |
| `show` | `"all"` | How many entries to show: `"all"`, or a number such as `15` (`limit` is its old name) |
| `rest` | `"more"` | With `show = N`: the entries past N go into one **More…** submenu (`"more"`), or are left out (`"hide"`, for example the 10 newest files only) |
| `item { label command in_terminal }` | label `{filename}` or `{label}` | How each entry looks and what it runs. A glob entry without `command` opens with `open_with` or the system opener. A command or lines entry without `command` is shown as plain text |

At most 1,000 entries are taken from command output or a file, and at most 10,000 files from a
glob. Symlinked folders are not followed.

A watched glob watches the folders its listing goes into, to its `depth`, and no others (on Linux
each takes one inotify watch, at most 1,024 for one glob; past that, gensystray warns once and
changes in the other folders show at the next listing). File events are gathered for 50 ms, so a
burst of writes to one file is one event. A glob is listed again at most once at a time: events
that come while it is being listed give one more listing when it ends.

## Instances

```
tray { icon = "shared.png" }           # shared by every instance
item "Shared" { command = "..." }      # added to every instance, after the instance's own items
instance "work" { tray { tooltip = "Work" } item "VPN" { ... } }
instance "home" { section "Media" { ... } }
```

Each `instance` is its own tray icon. Keys outside any instance are shared: an instance's `tray`
keys override the shared ones, and shared items and sections are appended to its menu.
`--instance NAME` runs one instance only.

## Starting at login

- Linux: put `gensystray` in your desktop's autostart (`~/.config/autostart/`), or add
  `exec gensystray` to the i3 or sway config.
- Linux with systemd: `systemctl --user enable --now gensystray` (the package installs the unit;
  it restarts gensystray if it ever stops). This needs a desktop that starts
  `graphical-session.target` (KDE, GNOME, sway with a session manager); on i3 use `exec gensystray`.
- macOS: add the `gensystray` binary under System Settings → General → Login Items.

Applications started from the menu do not stop when gensystray stops or restarts (the systemd unit
has `KillMode=process`), and they write their messages to gensystray's log. When gensystray stops,
it stops the commands that belong to the config (labels, lists, live commands) and still starts a
command you clicked just before. It stops the same way on SIGTERM, SIGINT or SIGHUP, and when the
session ends without telling it: on Linux, when the X display goes away (XEmbed) or the session
bus does (StatusNotifierItem, checked every 5 s), so no copy keeps running without a tray. It then
exits with status 0, so the systemd unit does not restart it.

Programs started this way do not read your shell profile. `login_env` (on by default) takes care
of that; `path` and `env` add to it.

## Testing a config without a tray

`gensystray --backend log --config FILE` prints the menu as text instead of showing a tray. It
reads commands on stdin: `click Section > Entry`, `open` (as if the menu opened), `wake`, and
`quit`.
