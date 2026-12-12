# Proofs

Machine-checked proofs of properties the Rust code relies on. Check them with
`lean <file>` (Lean 4, version in `lean-toolchain`); CI runs them on every push.

| File | Property | Rust code | Matching test |
|---|---|---|---|
| `ShQuote.lean` | A template value spliced into a shell command, unquoted or inside `'…'` or `"…"`, is read by the shell as exactly its own characters, all literal, and leaves the lexer in the state it was in. No value can end a quote, start a command or expand anything. | `sh_quote`, `Template::render_shell` in `crates/gensystray-config/src/template.rs` | `sh_quote_is_the_proved_function`, `sh_quote_splices_survive_a_real_shell` (random values through the real `/bin/sh`) |

The proof covers a model of POSIX quoting (XCU 2.2); the property test checks the model
against a real shell. Other properties are checked by tests instead (see
`docs/rewrite/graphen-notes.md`): glob matching and natural order by property tests, emit
termination by the cycle check at load time, and exactly-once `on` blocks and dropped stale
generations by invariants asserted after every step of random event sequences
(`random_event_sequences_keep_every_invariant`).
