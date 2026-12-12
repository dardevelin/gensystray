# UX fixes: proposals (2026-12-12)

Source: the new-user test of 3.0.0-alpha.1 (14 barriers) and the live-command review (8 problems).
Each fix keeps the Graphen split: new behaviour enters the core as an **Event**, leaves as an
**Effect**, and is decided by pure code with replay tests. I/O stays in the endpoints. A job that is
its own program stays its own program (`gensystray-xembed`).

## Config syntax added

```
tray {
  open_with { "*.md" = ["code"]  "*.pdf" = "zathura"  "*/" = ["code"] }   # "*/" = folders
  terminal  = ["kitty", "-e"]            # default: $TERMINAL / first known terminal; Terminal.app
  path      = ["/opt/homebrew/bin", "~/.local/bin"]   # put in front of PATH for every command
  env       { EDITOR = "nvim" }          # extra environment for every command
}

item "htop" { command = "htop"  in_terminal = true }

section "Containers" {
  populate {
    from    = "command"                  # one item per output line; "label<TAB>value" splits
    command = "docker ps --format '{{.Names}}'"
    refresh = "30s"                      # optional; also runs at start
    refresh_on = ["open"]                # run again when the menu opens
    item { label = "{label}"  command = ["docker", "restart", "{value}"] }
  }
}

section "Hosts" { populate { from = "lines"  file = "~/.cache/hosts.txt" } }   # watched, no polling

section "Projects" {
  populate {
    pattern = "~/projects/*"   type = "dir"          # "file" (default) | "dir" | "any"
    sort = "newest"            limit = 20            # rest goes to a "More…" submenu
  }                                                  # no command: opens with open_with / the opener
}

item "Battery" {
  live {
    refresh = "1m"  update_label = "pmset -g batt | grep -o '[0-9]*%'"
    show_in_bar = true                   # macOS: text next to the icon; Linux: tooltip
    refresh_on  = ["open"]               # wake always refreshes
    on_error    = "keep"                 # default; "show" shows the failed output
    on timeout { label = "battery: no answer" }
    on error   { notify = "battery check failed" }
    on output "charging" { tray_icon = "battery-charging" }
  }
}
```

Placeholders, by context (an unknown `{word}` close to a known one is a warning with a suggestion;
a known one used where it has no value is an error):

| Context | Placeholders (environment variable) |
|---|---|
| glob populate item, `on watch-*` | `{filepath}` `{filename}` `{name}` (no extension) `{dir}` (parent path) |
| command / lines populate item | `{label}` `{value}` (`GST_LABEL`, `GST_VALUE`) |
| `on emit` | `{value}` |
| anything else | none |

## Barriers and fixes

| # | Barrier | Fix | Where |
|---|---|---|---|
| 1 | No list from a command | `populate { from = "command" }` and `from = "lines"`; Spawn with capture / WatchFile+ReadFile; a pure node turns text into entries | config, core |
| 2 | Folders cannot be listed; wildcard only in the last part; `{a,b}`, `**` broken | the pattern splits into a fixed root and segments; segment matcher with `**`, `{a,b}`, dotfile rule; `type`; folders are leaves | config, core (glob) |
| 3 | Broken/missing config at start exits | start in error mode: error icon, error in the menu, "Open config file", hot reload stays on; first run writes a starter config | core, run.rs |
| 4 | Failed/timed-out live command blanks the label; messages name no item | `Exit::TimedOut`; stderr tail in `ProcessExited`; failures keep the last label (`on_error`); `on timeout`/`on error`; every message names the item and command | core, runner |
| 5 | No status in the bar; icon per state is awkward; icons fight | `show_in_bar`; `on … { tray_icon }`; warning when two items drive the tray icon; check warns on missing icon files | config, core, backends, cli |
| 6 | Unknown/misplaced placeholders are silent | context-aware placeholder diagnostics; `{name}`, `{dir}` added | config |
| 7 | No default "open with" | file/folder items without a command open with `open_with` or the platform opener; `terminal`, `in_terminal`, `path`, `env` | config, core, runner |
| 8 | No ordering/limit for long lists; text sort; dotfiles | natural sort everywhere; `sort = newest/oldest/name/none` on populate; `limit` + "More…"; dotfiles only when asked | config, core |
| 9 | README is the v2 manual | `docs/CONFIG.md`: full key reference, placeholder table, platform notes, autostart, PATH | docs |
| 10 | Reload warnings only on stderr; undo unclear | warnings and errors shown at the top of the menu; undo hidden while broken, labelled "Undo last config change" | core |
| 11 | `check` misses wrong types, empty items, live without a label; wrong error positions; errors in rounds | type checks, empty-item warning, live-source check; unterminated string at its quote; unclosed `{` blamed on the block whose next line starts a new entry; lowering never stops at the first error | config |
| 12 | `sort = "name"` moves separators; migrate copies it | sorting is per group between separators; migrate notes the change | config |
| 13 | Shared items must be copied per instance; `--instance` typo unhelpful | top-level sections and the top-level `tray` block are shared by every instance (instance values win); the error lists the instance names | config, cli |
| 14 | Log backend hard to read; no clicks | tree output with commands, notifications and runs; stdin commands `click <label>` (`A > B` for submenus), `open`, `wake`, `quit` | run.rs, LogTray |

Live-command fixes (review of 2026-12-12):

| # | Problem | Fix |
|---|---|---|
| A | Detached grandchild holds stdout: item frozen forever | runner reports the exit when the child exits; reads at most 250 ms more |
| B | (safety net) | core treats a run silent past timeout + 5 s as lost and frees the item |
| C | `live.command` piles up | one run at a time covers every live command |
| D | Failure replaces the label | see barrier 4 |
| E | Stale after sleep; no refresh on open | `Event::Woke` (shell sees wall time jump) refreshes every live item and command source; `Event::MenuOpened` serves `refresh_on = ["open"]` |
| F | Reload restarts every command; no cap | unchanged items keep their schedule; at most 16 captured runs at once, the rest wait; automated commands (`on` blocks, watch, emit) are capped separately (alpha.2) |
| G | `backend = auto` picks XEmbed when the panel starts late | Wayland: always SNI; X11: wait up to 5 s for an SNI host, then XEmbed if the helper exists, else SNI (it appears when the host does); never exit |

## Status (2026-12-12): all done, and the test that shows each one

Core tests are in `crates/gensystray-core/src/state/tests/ux.rs`. End-to-end tests (the real binary,
log backend, stdin clicks) are in `crates/gensystray/tests/ux.rs`. Config tests are in
`crates/gensystray-config/src/lower/tests.rs`.

| # | Before | After | Shown by |
|---|---|---|---|
| 1 | A script had to rewrite the config to list things | `populate { command = "…" }` makes one entry per output line (`label<TAB>value`); `file = "…"` makes one per line of a watched file | `barrier_1_command_output_becomes_items_without_editing_the_config`, `barrier_1_lines_of_a_watched_file_without_a_command_are_labels`; e2e `barrier_1_command_output_becomes_clickable_items` |
| 2 | `~/projects/*` listed files only; wildcards only in the last part | `type = "dir"`, wildcards in any segment, `**`, `{a,b}`; dotfiles only when asked | `barrier_2_folders_list_and_open_with_the_platform_opener`; glob property tests `matcher_agrees_with_the_reference`, `double_star_agrees_with_the_reference`; e2e `barrier_2_and_7_folders_are_listed_and_open_with_a_rule` |
| 3 | A broken config at start: exit code 1, no tray | Error tray: "⚠ Config error", the messages, "Open config file". Fixing the file turns it into the real tray in place | `barrier_3_a_broken_config_at_startup_shows_an_error_tray_with_open_config`; e2e `barrier_3_a_broken_config_shows_an_error_tray` |
| 4 | A failed run blanked the label; logs named no item | The last good label stays; the message is logged once with the item and the stderr line; `on timeout`, `on error`, `on_error = "show"` | `barrier_4_failures_keep_the_last_good_label_and_log_once`, `barrier_4_on_error_show_shows_the_failed_output`; e2e `barrier_4_a_failed_refresh_keeps_the_last_good_label` |
| 5 | No text in the bar; per-state icons awkward | `show_in_bar`; `tray_icon` in `on` blocks (restored after); warning when two items drive the icon | `barrier_5_show_in_bar_puts_live_text_next_to_the_icon`, `barrier_5_on_blocks_can_switch_the_tray_icon_and_restore_it`, `barrier_5_two_items_driving_the_tray_icon_warn` |
| 6 | Wrong placeholders were silent | Error where a placeholder has no value; warning with "did you mean" for misspellings; `{name}`, `{dir}` | `placeholders_without_a_value_are_errors`, `misspelt_placeholders_warn_and_awk_stays_quiet` |
| 7 | No default "open with" | `open_with` rules (tray and section, `*/` for folders), the platform opener otherwise; `in_terminal`, `terminal`, `path`, `env` | `barrier_7_open_with_rules_by_name_folder_and_section`, `barrier_7_in_terminal_and_tray_env_and_path_reach_every_command` |
| 8 | Long lists: no limit, text sort | `sort = "newest"`/`"oldest"`/`"name"` (natural), `limit` with "More…" | `barrier_8_long_lists_sort_newest_and_overflow_into_more`; `order_laws_hold_on_random_strings` |
| 9 | Only the v2 README | `docs/CONFIG.md`: every key, defaults, placeholder table, platform notes, autostart, PATH | (document) |
| 10 | Warnings only on stderr; undo unclear | "⚠ N config warnings" submenu; undo hidden while broken, named "Undo last config change" | `barrier_10_warnings_are_listed_in_the_menu`, `barrier_10_undo_is_hidden_while_the_config_is_broken`; e2e `barrier_10_warnings_are_listed_in_the_menu` |
| 11 | `check` missed types and empty items; wrong positions; errors in rounds | All checks added; positions fixed; every error in one pass | `barrier_11_a_command_must_be_a_string_or_an_array`, `barrier_11_an_item_that_does_nothing_warns`, `barrier_11_every_live_error_is_reported_in_one_pass`, `unterminated_string_points_at_its_quote`, `unclosed_item_is_blamed_not_its_section` |
| 12 | `sort = "name"` moved separators | Sorting per group between separators, numbers by value; migrate adds `sort` only when the order differs | `barrier_12_sorting_keeps_separators_in_place_and_numbers_by_value`, `separators_stay_in_place_and_need_no_sort` |
| 13 | Shared items copied into each instance | Top-level `tray`, items and sections are shared; the instance's values win | `barrier_13_top_level_items_and_tray_are_shared_by_every_instance` |
| 14 | Log backend hard to read, no clicks | Tree output; stdin `click A > B`, `open`, `wake`, `quit` | `parses_stdin_commands` (run.rs); every e2e test drives it |

| Live fix | Shown by |
|---|---|
| A: detached or background child froze the item | runner tests (setsid grandchild, `sleep 20 & echo`); e2e `live_fix_a_a_background_job_does_not_freeze_the_label` |
| B: a run that never reports | `live_fix_b_timeouts_match_on_timeout_and_lost_runs_are_given_up` |
| C: `live.command` piled up | `live_fix_c_a_slow_command_counts_as_in_flight`; in-flight invariant in `random_event_sequences_keep_every_invariant` |
| D: failure replaced the label | see barrier 4 |
| E: stale after sleep; no refresh on open | `live_fix_e_menu_open_and_wake_refresh_now` |
| F: reload restarted everything; no cap | `live_fix_f_reload_keeps_the_schedule_of_unchanged_items`, `live_fix_f_captured_runs_are_capped_and_queued_in_order`; cap invariant |
| G: `backend = auto` picked XEmbed too early | **not tested automatically.** `verify_sni.sh` checks `host_available` with and without a watcher; the 5 s wait in `auto_backend` (run.rs) has no test yet |

## Interfaces (fixed before the work split)

- `Event`: `ProcessExited { run, exit, stdout, stderr }`, `FileRead` carries the whole text (64 KiB
  cap), `ConfigReplaced { config, warnings }`, `MenuOpened { instance }`, `Woke`.
- `Exit::TimedOut`; `Exit::failed()`.
- `CommandSpec { program, env: Vec<(String, String)>, path: Vec<String>, terminal: Option<Terminal> }`;
  `Terminal::{Default, Custom(argv)}`.
- `Env { home, config_dir, opener, config_file }`.
- `glob::Entry { rel, is_dir, mtime }`.
- `TrayModel.bar_text`.
- Helper protocol: `bar <text>` record; the helper reports `opened` when its menu shows.

## Work split

- Core and config (lead): `crates/gensystray-config/**`, `crates/gensystray-core/src/{lib,state,glob,menu}.rs`, docs.
- Endpoints (agent): `crates/gensystray-platform/**`, `crates/gensystray-xembed/**`,
  `crates/gensystray-core/src/proto.rs`, `crates/gensystray/src/{run,cli}.rs`.
