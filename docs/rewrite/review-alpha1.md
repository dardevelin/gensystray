# Review of v3.0.0-alpha.1

Two independent reviews (Codex and a Claude agent), 2026-12-12, read the code with the design
documents (DESIGN.md, graphen-notes.md, EXECUTION.md). Each finding was checked before it was fixed;
the critical ones were reproduced with the real binary. Fixed in alpha.2.

| # | Finding | Fix | Regression test |
|---|---|---|---|
| A | Shell injection through a placeholder: after `"$(...)"` in the same quotes, and after a backslash inside `"..."`. The Lean proof covered the quoting function, not the lexer that chose the quoting | Placeholders become references to `GST_*` environment variables; the values travel in the environment. `render_shell` takes no values | `template.rs`: `review_injections_are_closed`, `random_values_never_run_and_arrive_unchanged` |
| B | Applications started from the menu died on Exit (stderr was a pipe → `SIGPIPE`); the systemd unit killed them on restart | Runs without capture get no pipes; `KillMode=process` | `runner.rs`: `without_capture_the_child_gets_no_pipes`; `tests/ux.rs`: `review_b_an_application_started_from_the_menu_outlives_gensystray` |
| C | Linux: open/read events counted as changes, so every read of the config or a watched file caused the next one | `kinds()` drops access events except close-write | `fs.rs`: `reads_are_not_changes`; `tests/ux.rs`: `review_c_reads_do_not_reload_the_config` |
| D | `on output` required exit 0 (v2 did not) | Matches whatever the exit code; a handled failure is not logged and shows its output | `review.rs`: `d_*` |
| E | A command source slower than its refresh made the loop spin | A running source's past `due` is no wakeup | `review.rs`: `e_a_slow_command_source_does_not_spin_the_loop` |
| F | Reload started a second copy of a live item's `command`; Exit left it running | Reload and Exit kill every supervised run | `review.rs`: `f_*` |
| G | `on watch-*` / `on emit` commands had no cap | Automated runs: 16 counted at once, 30 s slot, 256 waiting, never killed | `review.rs`: `g_*` |
| H | The login environment blocked the loop up to 6 s, ran with `login_env = false`, its reader could hang | Captured on a thread, started at load only when needed; commands wait in the runner; the reader waits 500 ms after the shell exits | `runner.rs`: `commands_wait_for_the_login_environment_without_blocking`, `killing_a_waiting_command_reports_it`; `login_env.rs`: `a_background_job_holding_stdout_does_not_delay_the_capture` |
| I | A first failure skipped its `on` block's commands and emit | Commands and emit run before the "no label yet" return | `review.rs`: `i_a_first_failure_still_runs_the_on_block` |

Medium findings fixed: symlinked config reload (`fs.rs`: `a_symlinked_config_reloads_when_its_target_changes`);
out-of-order listings and reads (sequence numbers; `review.rs`: `an_older_listing_never_replaces_a_newer_one`);
v2 `depth` on a basename pattern (`lower/tests.rs`: `v2_depth_on_a_file_pattern_searches_subfolders`);
`migrate` and live signals across instances (`migrate.rs`: `makes_a_live_signal_global_when_another_instance_listens`);
stale icon or tooltip after reload (`review.rs`: `a_removed_live_item_leaves_no_icon_behind`);
history trim and migrate backup (`notify.rs`, `cli.rs` tests); brace expansion and **More…** depth bounds
(`glob.rs`, `render.rs` tests); SNI start retry; `waitid` `EINTR`; CI actions pinned by SHA, `--locked`,
the Lean installer checked by hash; documentation claims corrected (CONFIG.md, DESIGN.md, PERF.md,
proofs/README.md).

## Second review (Codex, of the fixes)

Codex reviewed the fixes above and found 13 defects; all are fixed, with tests.

| # | Finding | Fix | Test |
|---|---|---|---|
| 1 | A click just before Quit, while the login environment was read, never ran | `stop()` in run.rs starts waiting commands, waiting at most 6 s | `tests/ux.rs`: `review2_a_click_just_before_quit_still_runs` |
| 2 | Quit (stdin, signal) left supervised runs alive; only the menu Exit killed them | `State::shutdown` kills them on every quit path | `review.rs`: `shutdown_kills_supervised_runs_only`; `tests/ux.rs`: `review2_quit_stops_running_live_commands` |
| 3 | Brace expansion was still exponential with equal branches (`{a,a}` repeated) | groups combined left to right, duplicates removed after each group: work grows with groups × 256, and no result is lost (an interim step limit lost results; the re-check caught it) | `glob.rs`: `brace_expansion_is_bounded` |
| 4 | A new automated run could overtake a waiting one | a new run queues behind waiting runs of its kind | `review.rs`: `new_automated_runs_queue_behind_waiting_ones` |
| 5 | Automated runs that never end could pile up | at most 64 alive | `review.rs`: `automated_runs_alive_at_once_are_bounded` |
| 6 | A run that waited for the login environment could be declared lost early | `Event::ProcessStarted` restarts its lost-run clock | `review.rs`: `a_late_start_restarts_the_lost_run_clock` |
| 7 | `GST_*` from gensystray's environment or the profile reached commands | the runner removes `RESERVED_ENV` before it sets the command's own | `runner.rs`: `reserved_variables_are_never_inherited` |
| 8 | `<<` in `$((1 << 2))` started a heredoc that never ended (quoting only, not code) | heredoc delimiters tracked; `<<` inside `(( ))` and `<<<` are not heredocs; a placeholder in a quoted heredoc is an error | `template.rs`: `heredocs_end_and_shifts_are_not_heredocs` |
| 9 | `migrate` missed a cross-instance signal when the listening instance also produced it | no exception for local producers | `migrate.rs`: `a_local_producer_does_not_hide_one_in_another_instance` |
| 10 | A watch event deeper than `depth` ran the watch command | `Glob::limited` bounds matches to the listed levels | `review.rs`: `watch_events_respect_depth` |
| 11 | A config symlink pointed at another file was not followed | `watch_config` again after every reload | `fs.rs`: `a_retargeted_config_link_is_followed_after_watching_again` |
| 12 | `replace_file` could delete an existing file with its temporary name | only a file it created is removed | `notify.rs`: `a_taken_temporary_name_is_left_alone` |
| 13 | A failed SNI retry thread blocked later retries | the instance is forgotten, so the next `show` tries again | (not testable without failing thread creation) |

## Third review (Codex, of the second-review fixes)

Codex found 10 of its 13 findings fixed and 3 partly fixed, plus new defects. All are fixed, with tests.

| Finding | Fix | Test |
|---|---|---|
| A run held for the login environment could still be declared lost (the start report came through the channel) | the runner returns "held"; run.rs tells the core at once (`Event::ProcessWaiting`, no lost-run clock), and `ProcessStarted` when it starts | `review.rs`: `a_held_run_is_never_lost_while_it_waits` |
| Heredocs inside `( )` and `$( )` were not seen; `<<'END MARK'` broke later quoting | levels carry an arithmetic flag: `<<` is a shift only in `$(( ))`/`(( ))`; delimiters are parsed as shell words | `template.rs`: `heredocs_end_and_shifts_are_not_heredocs`, two more property-test contexts |
| The brace step limit dropped real results (`{a,}` × 16 lost the empty prefix) | left-to-right expansion with duplicates removed after each group | `glob.rs`: `brace_expansion_is_bounded` |
| A full queue dropped a new run although slots were free in the same step | the queue drains before it refuses | `review.rs`: `a_full_queue_makes_room_before_it_drops` |
| A config link whose target was briefly missing lost its reload | the link is followed without the file; earlier watches stay when it cannot be resolved | `fs.rs`: `a_config_link_whose_target_is_briefly_missing_still_reloads` |
| After a link was pointed elsewhere, relative paths kept the old folder, and the same text did not reload | `State::set_env` before each reload; a changed folder reloads | `review.rs`: `a_new_config_folder_reloads_even_unchanged_text` |
| An item label starting with `global.` lost its v2 signal (`global_cpu`) | only an explicit `signal_name` keeps `global.` (`explicit_signal`) | `migrate.rs`: `an_item_label_starting_with_global_keeps_its_v2_signal` |
| `migrate` could write a config that does not load | the result is loaded first; on errors nothing is written | `cli.rs`: `migrate_refuses_a_result_that_would_not_load` |

## Fourth review (Codex, of the third-review fixes)

| Finding | Fix | Test |
|---|---|---|
| A reload that failed still moved relative paths to the new link target | `set_env` only after a config loads | (run.rs order; covered by the reload tests) |
| Undo kept the new folder | Undo saves and restores the environment with the config | `review.rs`: `undo_restores_the_config_folder` |
| `<<''` and `<<"A\"B"` were not seen as quoted heredocs | empty quoted delimiters count; escapes inside `"..."` delimiters | `template.rs`: `heredocs_end_and_shifts_are_not_heredocs` |
| A quoted heredoc inside `$(...)` inside an unquoted heredoc accepted a placeholder | an unquoted heredoc body opens `$(`, `$((` and backtick levels, and resumes when they close | same test, plus a property-test context |

## Fifth review (Codex, release gate)

The five fourth-review fixes were confirmed. New: bash evaluates arithmetic text, and array
subscripts in it run `$(...)`: `GST_VALUE='a[$(touch x)]' sh -c 'echo $(( ${GST_VALUE} + 1 ))'`
creates `x` (reproduced with `/bin/sh` = bash). The rendered `"${GST_VALUE}"` inside `$((...))`
only gave a syntax error, but the context is unsafe in general. A placeholder inside `$((...))` or
`((...))` is now an error whose help shows a number check (`template.rs`:
`placeholders_in_arithmetic_are_refused`); docs/CONFIG.md has a "Numbers" section for values used
in arithmetic through variables, `let` or `[[ -eq ]]`. The diagnostic for a quoted heredoc now
says to remove the quotes (it suggested `$GST_VALUE`, which stays literal there).

The claim about values is stated exactly: a value is never part of the script text and is always
one argument; it runs only as the command name, through the command's own `eval`/`sh -c`, or in
bash arithmetic, where placeholders are refused. The macOS terminal wrapper quotes with the
proved `sh_quote`.

Open: one XEmbed helper per instance (v2 used one GTK process); a dbusmenu click in flight while
the menu changes can hit the neighbouring entry (positional ids in ksni; not reproduced); Undo
does not change the file; reader threads of a captured run stay until a detached grandchild closes
the pipe; no Linux performance numbers; the container tests in `debug/rust` do not run in CI.

## Sixth review (Codex GPT-6.3-Astra, adversarial)

Three adversarial reviews (migration and template safety, macOS packaging, runtime design). Codex
then wrote a failing test for each finding; 13 of 14 failed as claimed. R7 (`stop()` could pass
its 6 s limit under a flood of inputs) did not reproduce: it ended at 6.00 s. Fixed in `8cb9dbd`
(R1–R4, R6) and in the commit after it (M1, M2, P1–P5); R5 (a link inside a chain of links is
not watched) is an accepted limit, documented in docs/CONFIG.md.

| Finding | Fix | Test |
|---|---|---|
| R1: a login shell that never answers held runs forever and used up the captured slots | the runner holds a run at most `MAX_HOLD_MS` (8 s), then starts it with gensystray's own environment; the core's lost-run clock covers the hold; `stop()` starts launches still waiting instead of dropping them | `review.rs`: `held_runs_that_never_start_free_their_slots`, `a_held_run_is_lost_only_after_the_longest_hold`; `runner.rs`: `a_hold_ends_after_the_longest_wait`; `run.rs`: `stop_ends_in_time_and_starts_waiting_launches` |
| R2: a reload dropped accepted `on` block commands waiting in the queue, and the transition never fired again | waiting automated runs stay across a reload while their instance exists | `review.rs`: `a_waiting_transition_command_survives_an_unrelated_reload` |
| R3: a new config folder with the same text kept entries, labels and `on` state from the old folder | when the folder changes, instances keep only their id | `review.rs`: `a_new_config_folder_drops_entries_from_the_old_one` |
| R4: 64 long-running automated commands blocked automation in every instance for the session | the alive and queue caps are per instance; a full share is logged once | `review.rs`: `long_running_automation_of_one_instance_never_blocks_another`, `a_full_share_of_long_running_automation_is_reported_once` |
| R6: deeply nested braces overflowed the stack | braces nest at most 16 deep (deeper stay literal); alternatives are capped while they are built | `glob.rs`: `deep_brace_nesting_fits_a_small_stack`, `braces_nested_too_deep_stay_literal` |

| Finding | Fix | Test |
|---|---|---|
| M1: migration turned an explicit `signal_name = "global.CPU"` into `global.cpu`; v2 had cleaned it to `global_cpu`, so its listeners lost it | a live item keeps its v2 name; an explicit name is rewritten when v3 would read it differently | `migrate.rs`: `an_explicit_global_signal_name_keeps_its_v2_listener`, `…_reaches_its_v2_listener_in_another_instance` |
| M2: promoting `cpu` to `global.cpu` merged it with an existing, separate `global.cpu` | a promoted name skips names already used (`global.cpu_2`); a note says that `global.` emits, dead in v2, now work | `migrate.rs`: `a_promoted_signal_does_not_merge_with_an_existing_global_one` |
| P1: `notarize` accepted any signed app in `dist/` | the app records its version and commit; `sign` and `notarize` refuse another build or uncommitted changes; notarize works on a private copy and checks the unpacked zip before the checksum | `packaging/macos/tests/app_test.sh` p1 |
| P2: `lipo` read `target/` even when cargo built elsewhere | `--target-dir` is passed explicitly and read back | p2 |
| P3: `CFBundleShortVersionString` was `3.0.0-alpha.2`; every 3.0.0 prerelease had build `3.0.0` | `x.y.z`, and a build number that grows with every release | p3-short, p3-build |
| P4: the reload test allowed one reload anywhere, on every platform | none after the first menu open; one before it, on macOS only | `ux.rs`: `review_c_reads_do_not_reload_the_config` |
| P5: the alpha.2 notes did not say to quit v2 and remove its Login Item | steps to switch, and to go back | p5 |

