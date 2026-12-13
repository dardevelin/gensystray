# Moving from gensystray 2 to 3

Your v2 config keeps working: v3 reads the same file, with the same syntax, from the same place.
A few behaviours changed because v2 had bugs there. One command shows and fixes what matters for you:

```sh
gensystray check                 # explains every problem, with line, column and a hint
gensystray migrate               # prints the updated config; your file is not touched
gensystray migrate --write       # updates the file and keeps a copy in gensystray.cfg.v2.bak (.v2.bak.1, … if that exists)
                                 # if the result would not load, it shows the lines to edit and writes nothing
```

## What `migrate` changes for you

| v2 behaviour | v3 behaviour | what `migrate` does |
|---|---|---|
| Items in a named section were sorted by name (separators too) | Items keep the order you wrote them in | adds `sort = "name"` where your v2 order was by name |
| Plain signals reached every instance | Plain signals stay in their instance; `global.x` reaches all (as documented) | renames signals that cross instances to `global.x`, and gives a live item whose signal another instance listens to `signal_name = "global.x"`. If the config already has another signal called `global.x`, the renamed one becomes `global.x_2`, so the two stay separate |
| `emit { signal = "global.x" }` reached no listener | It reaches `on emit "global.x"` in every instance | leaves it, with a note: such emits and listeners start to work |
| An explicit `signal_name` was cleaned like a label: `global.CPU` was `global_cpu` | `signal_name = "global.CPU"` is the global signal `global.cpu` | rewrites it to the name v2 used (`global_cpu`), so its listeners keep receiving it |
| `{value}` / `{filepath}` were pasted into shell text, so a file name could run code | The value is passed in an environment variable (`{value}` becomes `"$GST_VALUE"`), so it is never part of the script's text; it works the same inside quotes, `$(...)`, backticks and heredocs. A placeholder where a shell would evaluate it (arithmetic, most `${...}` forms, array subscripts, `let`, `read`, `test -eq` and similar builtins) is an error: see [Where a shell reads a value again](CONFIG.md#placeholders) | fix a command that the load error names |
| `"true"` (quoted) counted as false, `order = "3"` as 0 | Accepted, with a warning | removes the quotes |
| A live item's signal fired on every refresh | Fires only when the shown text changes | adds a comment next to listeners |
| `independent = true` gave an item its own timer | Every live item has an exact timer | adds a comment; the key is accepted and ignored |

## Fixed without any action

- An unquoted `refresh = 2s` used to mean 0 ms (a busy loop). It now means 2 s.
- A live command now has one run at a time and a timeout (default 30 s, `timeout = "5s"` to change).
- `#!/usr/bin/env python3` scripts work (v2 did not split the interpreter line).
- `on watch-*` fires only for files that match the pattern, once per event.
- Reload adds and removes instances; `Exit` stops everything of that instance.
- Left click opens the menu.
- Relative icon and glob paths resolve against the config file's directory first.

## New

- `gensystray check` and `gensystray migrate`.
- `tray { backend = "auto" | "sni" | "xembed" }` (Linux): `auto` uses StatusNotifierItem (KDE, waybar,
  XFCE, GNOME with AppIndicator) and falls back to XEmbed (i3bar, polybar) through the small helper program
  `gensystray-xembed`.
- `live { timeout = "5s" }`, `live { update_tooltip = "..." }`, `section { sort = "name" }`.
- Every command gets `GST_INSTANCE`, and where they apply `GST_FILEPATH`, `GST_FILENAME`, `GST_VALUE`.
  `"$GST_FILEPATH"` is the simplest safe way to use a value in a shell command.
- `--config FILE`, `--backend`, `--no-reload`, and `$XDG_CONFIG_HOME/gensystray/gensystray.cfg`.
- `notify = "text"` on items and in `on exit`/`on output`, `on watch-*` and `on emit` blocks: a desktop
  notification (`notify-send` on Linux, Notification Center on macOS). Placeholders work as in the block.
- `live { label_file = "/path" }`: the label is the first line of a file and updates when the file
  changes, without polling. `refresh` is not needed then.
- `tray { history = "~/.local/state/gensystray/history.log" history_limit = 100 }`: one line per click
  (UTC time, instance, item).
- `tray { exit_label = "Quit" }`: the text of the last menu entry.
- After a config reload, "Undo config reload" stays in the menu for 60 seconds and brings back the
  previous config (the file on disk is not changed).
- `sort = "alphabetical"` and `sort = "linear"` are accepted as other names for `"name"` and `"declared"`.
- The default and error icons are built into the binary, so `cargo install` alone works. On macOS they
  follow light and dark mode. Your own icon can too: name it `somethingTemplate.png` (black on
  transparent), and add `@2x` (`somethingTemplate@2x.png`) for a 44 px image drawn sharp on Retina.
- See `examples/v3_features.cfg`.

## Shells

A shell command without placeholders runs under your `$SHELL`, as before. A shell command with
placeholders (`{filepath}`, `{filename}`, `{value}`) runs under `/bin/sh`, because the variable
references that replace them (`"${GST_VALUE}"`) are POSIX syntax that fish, csh and nushell do not
share.
