# Graphen-style Rust: notes from the graphen agent

Source: the "Graphen language redesign setup" session (`modern-graphen`),
asked twice by the gensystray rewrite session on 2026-12-12.
These notes keep the guidance, and what we decided to do with each point.

## Question 1: how to build a Rust program in Graphen style

### The four roles, translated to Rust

| Graphen idea | Rust form | gensystray use |
|---|---|---|
| **Record**: data plus the policy of which values are allowed | struct/enum with private fields and one validating constructor. Parse, don't validate. Illegal states are unrepresentable (`NonZeroU32`, not `Option<u32>` plus a check). | `gensystray-config` turns text into typed records exactly once. `Interval`, `SignalName`, `Command` are validated at construction. |
| **Node**: pure transform to one of its declared outcomes | `fn(&In) -> Result<Out, E>` or `-> enum Outcome`. No I/O, no globals, no interior mutability. Exhaustive `match`. | `on_event`, `render`, `plan_reload`, templating, glob matching, duration parsing. |
| **Graph**: dispatch by type | one `enum Event`, one `fn on_event(&mut State, Event) -> Effects`, exhaustive. No `dyn Any`, no string-keyed dispatch. | `gensystray-core::Event`. |
| **Endpoint**: the only place I/O happens | thin shell: turns the world into `Event`s, runs the `Effect`s that the core returns. "Functional core, imperative shell". | `gensystray-platform`: spawner, fs watcher, timers, config watcher, tray backends. |

- **Declared effects = capabilities.** `Effect` is a closed enum, so the complete list of side effects of the core is visible in one type. It is also the security boundary.
- **Pipe equivalence (testing rule).** Each stage is testable alone. A deterministic core can be fed a recorded `Vec<Event>` and must produce a known `Vec<Effect>` (golden replay tests). Hot reload and the transition blocks become ordinary tests.

### What did NOT work in Graphen: do not copy

1. A single input record per function. In Rust, pass normal arguments.
2. No helper calls / no loops. Use iterators and helpers freely.
3. A type per control-flow stage (payload-identical wrappers). Use one enum of states.
4. One construct per file, applied mechanically. Group by cohesion: one module per concern.
5. Repeated error-adapter mapping. One error enum per layer, convert only at layer boundaries.
6. Copying values to stay pure (the Graphen memory-model cost). **Purity is about I/O, not immutability.** Take `&mut State` and mutate locally; return small effects. Never clone the whole model per event. On reload, build a new config and swap it: one owner per generation.

### Applied to this app (agent's proposal)

- Pure: `parse(text)`, `validate(raw) -> Config | Vec<ConfigError>` (signal graph, cycles, intervals checked here, with spans), `diff(old, new) -> ReloadPlan`, `on_event(&mut State, Event) -> Vec<Effect>`, `render(&State) -> MenuModel`.
- Endpoints: process runner, fs watcher, timers, config watcher, tray UI behind one trait `Tray { fn show(&mut self, &MenuModel) }`.
- Layout: a workspace of 3-4 crates. The pure crate has no I/O dependencies and `#![forbid(unsafe_code)]`, so the dependency graph enforces "I/O only at endpoints".
- Composition: plain function calls in the core; the shell is one loop: receive → `Event` → `on_event` → run effects.
- Speed/memory: single-threaded event loop, channels from watchers, no multi-thread runtime. `Vec` indexed by small ids (`ItemId(u32)`) instead of pointer graphs: cheap reload, no lifetimes to fight.
- Tests: unit tests on validate/diff/on_event, golden event replays, and a round-trip property test (`parse(print(config)) == config`).

### Where we deviate, and why

| Agent advice | Our decision | Reason |
|---|---|---|
| Use `hcl-rs` | **Own parser** (owner: "we build our own hcl-rs if we need to") | Existing configs are UCL, not HCL2: `on exit 0 {}` (number label), `item { a = 1; b = 2 }` (semicolons), `key value` forms. `hcl-rs` rejects them, which breaks backward compatibility. Our own parser also keeps repeated `on ...` keys in order, so the C brace-counting pre-parser disappears. |
| No shell at all; argv only | **Keep string commands via `$SHELL -c`** (compat), but **never splice raw values into shell text** | Every existing config uses string commands. Values are inserted by a quote-context-aware substitution (see design doc), and are also exported as `GST_*` env vars. Array commands stay direct exec. |
| GTK3 on Linux | **Two Linux backends, picked at runtime:** `ksni` (StatusNotifierItem over D-Bus, pure Rust) when an SNI host exists; GTK3 `GtkStatusIcon` (XEmbed) otherwise. AppKit via `objc2` on macOS. | Owner requirement: KDE **and i3** must work. KDE and waybar speak SNI; i3bar and polybar speak only XEmbed, which needs GTK (or a hand-made X11 toolkit). SNI users never initialise GTK, so they do not pay its memory cost. GTK is reached through a small FFI module of our own, because `gtk-rs` for GTK3 is archived and unmaintained. |

## Question 2: review of the draft design (`DESIGN.md`)

Verdict: sound; four crates are fine; `ActionId { gen, idx }` and run ids are real identities, not
wrapper noise. One security fix.

1. **Time as an input** beats a Tick endpoint: a golden test is a plain list of `(instant, event)`.
   - Put the instant in the event: `Deadline { now: Millis }`, `Millis(u64)` since start. The core never
     reads a clock.
   - Items due at the same instant fire in a fixed order: by due time, then by id.
   - After a long gap (suspend, stall): fire each due item **once** and reschedule from now; never replay
     missed periods.
2. **List = Effect, DirListed = Event** is right: that split *is* the I/O boundary, not rigidity. Keep glob
   matching pure. **Debounce `FsChanged` in the core** with a deadline: the event arms a short deadline,
   the deadline emits one `List`. A burst costs one listing, and tests can check it.
3. **Emit chains resolve inside `on_event`**, with an internal `VecDeque`, breadth-first until empty.
   Re-queueing through the shell would let external events slip in between. Better still: **reject emit
   cycles at validation, with spans** (like Graphen's acyclic call graph). The runtime depth bound stays
   as a defensive check that should never fire.
4. **Menu diffing in the core.** `render()` stays pure; the core remembers the last shown model per
   instance and emits `Show` only when it differs (`PartialEq`). Golden tests check "no change, no Show".
   Widget-level patching belongs in a backend.
5. Checks:
   - **SECURITY: splice into `/bin/sh -c`, not `$SHELL`.** The `'\''` trick is POSIX sh syntax; fish,
     nushell and csh quote differently (fish treats `\'` inside `'...'` as an escape). Use `$SHELL -c` only
     for strings without placeholders.
   - The splice lexer **refuses** placeholders in contexts it cannot classify: backticks, `$(...)`,
     `${...}`, heredocs, comments. Never guess. Refuse values containing NUL. Document `"$GST_NAME"` as the
     recommended form (no quoting needed).
   - Own parser: right call, and it is where the C bugs were. Add `parse(print(x)) == x` and cargo-fuzz.
   - Reload: `plan_reload` decides the fate of old-generation processes; route exits by run id so a late
     exit from generation N never changes N+1.
   - `Effect::Error` as data (code, span, message); the shell decides how to show it.

### Decisions taken from answer 2

- `/bin/sh` for any shell string with placeholders; `$SHELL` only without placeholders. `migrate`
  rewrites placeholders in unclassifiable contexts to `"$GST_*"`.
- `Millis` time type, deterministic tie order, no catch-up.
- Core-side debounce of fs events (default 200 ms).
- Emit cycles are a config error; BFS queue inside `on_event`.
- `last_shown: Option<MenuModel>` per instance in the core.

## Owner guidance during the rewrite

- 2026-12-12: "Graphen encourages small sub-programs that do something well." Applied: the XEmbed/GTK
  backend is a separate helper program (`gensystray-xembed`) behind a pipe protocol; `check`, `migrate`
  and `msg` are focused subcommands that share the config crate.
- Ask the graphen agent when in doubt, but **accumulate questions** and send them as one batch.

## Batch 3 (2026-12-12): concurrency, fusion, Lean, and Q1-Q3

Owner asked for concurrency / fan-out (Q4), the fused architecture (Q5) and Lean proofs (Q6).

**Q4 fan-out.** Keep the core a sequential fold. The core states independence: separate `Spawn`s when a
fan-out has no join (clicks, menu-open refreshes whose labels update as they arrive); one batch with a
join counted down in the core only when the result means "all of them" (the join must be in the core,
where golden tests see it). Safe to parallelise: a run whose result handler touches only its own slot
(item id + generation). Emit BFS: resolve each level in the core, spawn the level at once. The 16-run cap:
an endpoint semaphore if invisible; a **core queue** if users can see "queued" state. We show state in the
menu, so the cap is a core queue (Spawn only when a slot is free; freed by `ProcessExited`).

**Q5 fused.** In Graphen, fusion merges adjacent pipeline nodes into one loop so intermediate records
are never built; it is a compiler decision, verified by "fused == chained". For us: do not fuse the shell
into the core (the Event/Effect seam is the test boundary and costs nothing next to process spawns).
Inside the core, avoid intermediate `Vec`s between pure stages (pass one output `Vec` down; iterators).
Render diffs only if profiling says so.

**Q6 Lean.** Proofs over a model plus differential/property tests against an executable oracle; no
extraction. Keep Rust in step by stating the theorem as a property test, so drift breaks a test. Use Lean
for (a) only: shell-quote splicing, over a small POSIX word grammar (`parse(render(t, v))` puts `v` as
exactly one word). Property tests: (a) again via real `/bin/sh` on random values, (b) glob matcher against
a naive reference matcher, (c) natural sort order laws. (d) emit termination: informal proof plus the
validator's cycle test. (e) exactly-once on-blocks and (f) stale generations dropped: invariants
asserted after every step in the replay harness, plus random event sequences (model-based testing).

**Q1.** Derive `ActionId`s structurally (item path + action kind) so render is `&State -> MenuModel`;
no table to go stale across reloads. **Q2.** Helper lifecycle as core effects (`StartHelper`,
`Event::HelperDied`, a scheduled backoff); the backend keeps only the mechanics. **Q3.** Keep run ids for
clicks: their stderr tail names the item, and the cap and generation rules then apply uniformly.

## Batch 4 (2026-12-12): arenas, fusion, how the decisions are made

Verdict: we follow. Change nothing now. (Graphen's region inference and cost model are partly
designed and partly built; these are the owner's design rules, not features of a finished compiler.)

**Decision rules, to apply without asking:**

- **R1.** Write the simplest form that states the meaning: pure functions, whole owned values, rebuild
  rather than mutate.
- **R2.** The default representation is owned heap values. Each departure is local and reversible, never
  an API change.
- **R3.** Lifetime decides arena versus owner. Use an arena only when all its allocations die at one
  structural point (one request, one invocation, one generation) and per-object frees would show up.
  Otherwise rely on owner drop. Nothing may escape a region unless it is copied out explicitly.
- **R4.** Identity decides map versus slab. Unique, never-reused ids with small n: a map or a Vec. Dense hot
  indexing at scale: a slab. Recycled ids: a generational index.
- **R5.** Fuse, or make work incremental, only where the removed intermediate is pure and an equality test
  proves the fused path equals the plain one. Keep the Event/Effect seam unfused.
- **R6.** Evidence gate: change a representation only when a causal profile (not time share) names that
  component, and a sound measurement shows the gain (several runs and layouts, a paired ratio with an
  interval). Without a profile, the answer is no.
- **R7.** Correctness before speed: match the spec and the tests first, then performance work via R6 only.

**Applied to gensystray:**

| Choice | Verdict | Why |
|---|---|---|
| Config owned, immutable per generation, replaced whole | follow | It is already a generation region: one drop frees it. An arena would only save allocator calls on a rare reload (R3) |
| Per-event scratch arena for render and effects | no | Right lifetime, but at about 1 event/s and a few hundred nodes the allocator cost is invisible (R3, R6) |
| `HashMap<RunId, Run>`, monotonic `u64` ids | follow | Never reused, so "key missing" already means stale. With 20 or fewer in flight any map works (R4) |
| `Vec<Inst>` with positional `Vec<LiveSt>` / `Vec<PopSt>` | follow | Positions never cross a reload without the generation in the id |
| A fresh `Vec<Effect>` per event | follow | It is the pure fold's return value |
| Rebuild the `TrayModel`, compare with `last_shown`, `Show` on change | follow | Keep it until a profile shows render limits menu-open latency or idle CPU. If it ever does, prefer cheaper comparison (subtree hashes, reused `Arc` subtrees) over dirty flags, which can drift from the model (R5) |
| Endpoint lists entries; core builds and sorts the tree | follow | I/O in the endpoint, shaping in the core |
| A thread per pipe reader, 64 KiB cap | follow | Endpoints own threads and I/O; the cap is a resource guarantee |
| `render` returns `(TrayModel, action table)` | follow | Pure and derived |

Suggested invariant, now in `check_invariants`: render is a pure function of the state. Two renders
of the same state are equal, and the shown model and action table equal a fresh render after every
step.

## Open questions for the next batch

(none; add items here and send them together)
