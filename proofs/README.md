# Proofs

Machine-checked proofs of properties the Rust code relies on. Check them with
`lean <file>` (Lean 4, version in `lean-toolchain`); CI runs them on every push.

| File | Property | Rust code | Matching test |
|---|---|---|---|
| `ShQuote.lean` | A value quoted with `sh_quote` and put into a shell script, unquoted or inside `'…'` or `"…"`, is read by the shell as exactly its own characters, all literal, and leaves the lexer in the state it was in. No value can end a quote, start a command or expand anything. | `sh_quote` in `crates/gensystray-platform/src/runner.rs`: the `export NAME='value'` and `exec 'arg'…` lines of the macOS `.command` file that runs an `in_terminal` command | `sh_quote_is_the_proved_function`, `sh_quote_survives_a_real_shell` (random values through the real `/bin/sh`), `command_file_quotes_everything` |

The proof covers a model of POSIX quoting (XCU 2.2).

Template placeholders need no proof any more. Up to v3.0.0-alpha.1 they were spliced into shell
commands with `sh_quote`, and the proof covered the quoting function but not the lexer that chose
which quoting applied; the review of alpha.1 found two contexts that lexer got wrong, and both ran
code. Since alpha.2 a placeholder becomes a reference to an environment variable and the value
travels in the environment: `Template::render_shell` takes no values at all, so the script cannot
depend on them, and the shell never reads an expanded variable as code. The property test
`random_values_never_run_and_arrive_unchanged` in `template.rs` runs random and hostile values
through the real `/bin/sh` in every context. Other properties are checked by tests instead (see
`docs/rewrite/graphen-notes.md`): glob matching and natural order by property tests, emit
termination by the cycle check at load time, and exactly-once `on` blocks and dropped stale
generations by invariants asserted after every step of random event sequences
(`random_event_sequences_keep_every_invariant`).
