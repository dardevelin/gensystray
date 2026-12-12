# v2 behaviour and v3 compatibility decisions

Source: a full read of `gensystray_config_parser.c` and `gensystray.c` (v2.6.0), 2026-12-12.
"Keep" means v3 reproduces v2. "Fix" means v3 changes behaviour; `gensystray migrate` rewrites or
annotates a config when the change is visible.

## Syntax and keys (keep)

- Root: `tray`, `item`, `section` (single instance) or `instance "name" {}` blocks (multi instance).
- `tray`: `icon`, `error_icon`, `tooltip`, `max_emit_depth`.
- `item "name"`: `separator`, `show_label`, `command`, `emit`, `live`, `order`.
- `live`: `refresh`, `update_label`, `update_tray_icon`, `command`, `independent`, `signal_name`,
  plus `on exit N {}` / `on output "s" {}` with `label`, `command`, `emit`.
- `section "name"`: `item`, `populate`, `expanded`, `hierarchy_expanded`, `show_label`, `separators`,
  `order`, plus `on watch-change|create|delete {}` and `on emit "sig" {}` with `command`, `emit`.
- `populate`: `from` (`"glob"`), `pattern`, `watch`, `depth`, `hierarchy`, `item { label command }`.
- `emit`: `signal`, `value`.
- Unknown keys: warning, never fatal.
- `--instance <name>`, `GENSYSTRAY_PATH`, default `~/.config/gensystray/gensystray.cfg`.

## Rendering (keep)

- Final menu: named sections with `order` (ascending) → all top-level items → named sections without
  `order` (declaration order) → `Exit`.
- Collapsed section = submenu (empty submenu if no items). Expanded section = [line if top/both] [disabled
  header if show_label] items [line if bottom/both]. `separators`: missing/`true` = both, `"top"`,
  `"bottom"`, `"none"`, `false` = none.
- Item separators: `separator = true` or any string. Styles `top`/`bottom`/`both`; anything else is a
  plain line. `show_label` default: true for top/bottom/both, false otherwise. Table:

  | style | label on | label off |
  |---|---|---|
  | plain (`true`) | label only | line |
  | top | line, label | line |
  | bottom | label, line | line |
  | both | line, label, line | line, line |

- Live label: first line of stdout; empty output = empty label; item name until the first result.
  `on` blocks: declaration order, first match wins; `on exit N` exact code (-1 = killed by signal);
  `on output "s"` substring of the first line; the matched block's `label` replaces the text; its
  commands and emit fire only when the matched block changes; "no match" resets, so re-matching fires again;
  first match after start/reload fires.
- `update_tray_icon`: first line; empty = unchanged; `/`, `.`, `~` prefixes are files, else theme name.
- Glob: `~` expansion; wildcards (`*`, `?`) in the last component only; dotfiles match; symlinked dirs
  skipped; `depth` 0 = top dir, N levels, negative = 64; results sorted by label; `{filename}` includes
  the extension; `hierarchy` = subdirectories become submenus; `hierarchy_expanded` = inline with header.
- Emit on click: commands spawn, then the emit fires. `on emit` runs command then chained emit.
- Error icon chain: `error_icon` → `gensystray_error.png` beside the binary → `DATADIR` → `dialog-error`.

## Fixes (v2 quirk → v3)

| # | v2 behaviour | v3 | migrate |
|---|---|---|---|
| 1 | Invalid or unquoted `refresh` → 0 ms busy loop | Unquoted `2s` accepted; invalid = config error; item shows `[!] invalid refresh` and never runs | quotes the value |
| 2 | Watch re-expansion drops static/live items in the section; UAF | Re-expansion replaces only populate results | - |
| 3 | Reload leaves monitor contexts on freed config; UAF | Ids + generations; impossible by construction | - |
| 4 | N `on watch` blocks of one kind run N² commands | Each block runs once per event | - |
| 5 | `global.` emits reach nobody | `global.x` reaches every instance | - |
| 6 | Plain signals leak across instances; live labels cross-update | Plain signals are instance-scoped (as documented) | comment if an `on emit` listens to a signal only another instance emits |
| 7 | `on …` scanners match the first textual item/section anywhere, need `{` on the same line, miscount braces in strings | Real parser; scope-correct | - |
| 8 | `separator = "none"` warns | Accepted as plain line, no warning | - |
| 9 | Named sections sort unordered items by name (separators included); `order` ties reversed | Declaration order everywhere (as documented); stable ties; `sort = "name"` opt-in | adds `sort = "name"` where v2 order differed |
| 10 | `#!/usr/bin/env python3` fails (interpreter not split); body run as `interp -c` | Shebang split on whitespace; body written to a private temp file run as `interp [args] file`, like the kernel | - |
| 11 | Non-string array elements → `""`; non-string populate label crashes | Config error with span | - |
| 12 | Populate / watch / emit commands ignore `$SHELL` and shebangs | One rule everywhere: placeholders → `/bin/sh`; none → `$SHELL`; shebang anywhere | - |
| 13 | `on watch` fires for any file in the dir; hierarchy children unsorted | Only glob matches fire; all levels sorted | - |
| 14 | `max_emit_depth` process-global and sticky | Per instance; emit cycles rejected at validation | - |
| 15 | Missing `refresh` item keeps its emit | Config error; item disabled | - |
| 16 | `Exit` leaves timers running | Instance fully stopped | - |
| 17 | Reload never starts/stops instances; duplicates mis-matched | Reload adds/removes instances; duplicate names are an error | - |
| 18 | Label keeps trailing `\r` / spaces | Trailing whitespace trimmed | - |
| 19 | Error tooltip persists without `tooltip` | Cleared | - |
| 20 | Error icon found via `PATH` | Beside the running executable | - |
| 21 | Left click does nothing | Left click opens the menu | - |
| 22 | `on emit` prints a spurious warning | No warning | - |
| 23 | `on output "a\"b"` keeps the backslash | Normal string unescape | - |
| 24 | Live items emit `signal_name` every tick | Emit only when the shown text changes | comment where an `on emit` listens to a live signal |
| 25 | `"{filepath}"` in double quotes gives literal `'` characters | Quote-context-aware splice: correct value in any quoting | - |
| 26 | `{value}` / `{filepath}` in a double-quoted shell context allowed `$(...)` injection | Impossible (see DESIGN.md) | - |
| 27 | Relative icon/glob paths resolve against the process cwd | Config file directory first, then cwd | - |
| 28 | `"true"` string = false, `order = "3"` = 0 | Accepted with a warning | normalises the value |
| 29 | No timeout, no in-flight guard on live commands | One run in flight per item; timeout | - |
