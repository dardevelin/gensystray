# gensystray 3: Rust rewrite design

Status: draft, 2026-12-12. Graphen guidance: `graphen-notes.md`.

## Goals

1. Works on Linux (KDE, GNOME+AppIndicator, XFCE, sway/Hyprland via waybar, **i3/polybar**) and macOS.
2. Very fast, very low memory: no tokio, no GTK for SNI users, one core thread, zero wakeups when idle.
3. Safe and secure: `#![forbid(unsafe_code)]` everywhere except the two FFI tray modules; no shell
   injection by construction (values travel in the environment, never in the script); bounded output,
   bounded chains, bounded recursion, timeouts on every supervised child.
4. Easy to configure: existing configs keep working; `gensystray check` explains errors with
   line:column and a caret; `gensystray migrate` rewrites old configs into the canonical v3 form.

Targets (to be measured, not assumed): idle RSS under 6 MB with the SNI and macOS backends; startup
under 20 ms; 0% idle CPU without live items.

## Workspace

```
crates/
  gensystray-config/    pure. lexer, parser (UCL subset) -> AST with spans, lowering -> typed records,
                        diagnostics, templates and shell quoting, natural order, `migrate`. No dependencies.
                        lower/ has one module per scope: tray, item (and live), section (and populate),
                        value (typed access), signals (emit graph), keys (known keys per scope).
  gensystray-core/      pure. Event, Effect, `State::on_event`, glob matching and listing shape.
                        state/ has one module per concern: live, populate, click, signals, render
                        (pure: state -> model + action table); tests/ holds golden, ux and model tests.
  gensystray-platform/  endpoints. process runner, fs walker/watcher, config watcher, tray backends:
                        sni (ksni), xembed client (pipe to helper), macos (objc2). The only crate with I/O.
  gensystray/           binary. CLI (run, check, migrate, --instance, --backend), wiring, the event loop.
  gensystray-xembed/    helper binary (Linux only). GTK3 FFI, one icon, one menu, pipe protocol.
```

The core crates have no I/O dependency in `Cargo.toml`, so the build graph enforces "I/O only at
endpoints" (Graphen endpoint rule).

## Data flow

The diagrams in [EXECUTION.md](EXECUTION.md) show the program as built (threads, one loop turn,
a live item, a reload); the sketch below is the original plan.

```
          +---------------------- core thread ------------------------+
 Event -> | on_event(&mut State, Event, now) -> Vec<Effect>             | -> Effect
          | render(&State) -> MenuModel (only if a label/icon changed)   |
          +-------------------------------------------------------------+
   ^                                                                 |
   |  endpoints turn the world into Events      endpoints run Effects v
   +-- ProcessExited{run, code, stdout}       Spawn(CommandSpec)  -> process runner
   +-- FsChanged{watch, path, kind}           Watch/Unwatch(dir)  -> fs watcher
   +-- ConfigFileChanged / ConfigParsed(...)  ShowModel(Arc<MenuModel>) -> tray backend
   +-- MenuActivated(ActionId)                SetIcon / SetTooltip / SetError
   +-- Deadline (recv_timeout fired)          (timers are not an effect: see below)
```

- **Time is an input.** The core keeps `next_due: Instant` per live item in a small sorted vec and exposes
  `next_wakeup() -> Option<Instant>`. The loop calls `recv_timeout(next_wakeup - now)`. No GCD master tick,
  no timer threads, no wakeups without live items. `independent = true` is accepted and ignored (every
  item is now exact).
- **One core thread** owns `State`. UI toolkits that need the main thread (AppKit, GTK) own it; the core
  posts `Arc<MenuModel>` to them (`dispatch` main queue / `g_idle_add`). ksni runs its own D-Bus thread.
- **Ids, not pointers.** `InstanceId(u16)`, `ItemId(u32)`, `ActionId { gen: u32, idx: u32 }`. A menu click
  from an older generation is dropped. This removes the C use-after-free class on reload.
- **Records.** `Interval` (100 ms..24 h, validated), `SignalName` (validated chars, `global.` prefix
  parsed into a `Scope` enum), `Command` (`Exec(Vec<String>)` | `Shell(String)` | `Script{interpreter,
  body}`), `Template` (pre-split into literal / placeholder parts at parse time, with quote context).

## Event / Effect (closed enums)

```rust
enum Event {
    Deadline { now: Millis },                      // time is an input; the core never reads a clock
    ProcessExited { run: RunId, status: Exit, stdout: Box<str> },
    FsChanged { watch: WatchId, path: PathBuf, kind: FsKind },
    DirListed { watch: WatchId, entries: Vec<Entry> },
    MenuActivated(ActionId),
    MenuOpened(InstanceId),                        // optional refresh-on-open
    ConfigReplaced(Box<Config>),                   // read, parsed and validated by the loop thread (a 64 KiB parse)
    ConfigFailed(Diagnostics),
    Ipc(IpcRequest),                               // phase 2: `gensystray msg emit sig val`
}
enum Effect {
    Spawn { run: RunId, cmd: CommandSpec, capture: bool, timeout: Duration },
    Kill(RunId),
    Watch { watch: WatchId, root: PathBuf, depth: Depth },
    Unwatch(WatchId),
    List { watch: WatchId, root: PathBuf, pattern: Glob, depth: Depth },
    Show { instance: InstanceId, model: Arc<MenuModel> },
    Error { instance: InstanceId, message: Box<str> },
}
```

Emit chains run inside `on_event` (pure, breadth-first `VecDeque` until empty) and produce `Spawn`
effects; there is no signal library. Emit cycles are rejected at validation with spans; the depth bound
(default 16, max 256) is only a defensive check. `global.x` reaches every instance; plain `x` stays in its
instance (the C version could not do this).

## Commands and injection safety

- `command = ["a", "{filepath}"]` -> direct exec; placeholders fill argv elements only.
- `command = "a b"` without placeholders -> `$SHELL -c` (fallback `/bin/sh`), as in v2.
- `command = "a {filepath}"` with placeholders -> always `/bin/sh -c`. Since alpha.2 a placeholder is not
  replaced by its value: it becomes a reference to its environment variable, quoted for its context
  (`{v}` -> `"${GST_V}"`, inside `"..."` -> `${GST_V}`, inside `'...'` -> `'"${GST_V}"'`), and the value goes
  in the child's environment. `render_shell` takes no values, so no value can change the script, and the
  lexer that picks the context affects only quoting, never safety. alpha.1 spliced `sh_quote`d values;
  the review found two contexts the lexer misread (after `"$(...)"`, after a backslash), and both ran
  code. Values containing NUL are refused. The C version broke inside double quotes (`"$(...)"` in a
  filename executed).
- Values are also exported as `GST_FILEPATH`, `GST_FILENAME`, `GST_VALUE`, `GST_OUTPUT`, `GST_INSTANCE`.
- `#!` heredoc scripts: no placeholder substitution inside foreign languages; values come from env vars
  only (`check` warns if a script contains `{filepath}`).
- Every child: stdin `/dev/null`, own process group, always reaped. Three kinds (alpha.2):
  supervised runs (labels, icons, tooltips, command sources, a live item's `command`) capture stdout
  (64 KiB) and stderr (last 4 KiB), have a timeout (live default 30 s, `timeout = "5s"`), are killed by
  group on timeout, reload or Exit; automated runs (`on` blocks, watch, emit) and launches (clicks) get
  no pipes and are never killed, because they may start applications; automated runs are capped
  (16 counted at once, 256 waiting). The login shell's environment is read on a thread; commands that
  need it wait in the runner, never the loop.
- A live item never has two runs in flight: a due tick while running is skipped.

## Config

- Accepts the v2 syntax as it is (UCL subset: `key = value`, `key value`, `name "label" {}`, `;`/`,`
  separators, `#`, `//`, `/* */` comments, heredocs, arrays, numbers, bools). Repeated `on ...` blocks are
  ordinary AST nodes, so there is no pre-parser.
- Diagnostics carry spans; unknown keys get "did you mean" suggestions.
- `gensystray check [file]`: parse + validate + print diagnostics, exit code 0/1.
- `gensystray migrate [file] [--write]`: canonical printer; rewrites deprecated forms and adds comments
  where behaviour changed (`independent`, `global.` scope, placeholders inside `#!` scripts).
- New keys (v3): `tray { backend = "auto"|"sni"|"xembed" }`, live `timeout`, live `update_tooltip`,
  section/item `refresh_on_open`, phase 2: `ipc`, live `format = "json"` (waybar/xbar-style output).

## Linux backends

| Host | Protocol | Backend |
|---|---|---|
| KDE Plasma, waybar (sway, Hyprland), XFCE, GNOME + AppIndicator | StatusNotifierItem (D-Bus) | `sni` (ksni, feature `blocking` + `async-io`, no tokio) |
| i3bar, polybar, other XEmbed trays | XEmbed | `xembed`: the helper program `gensystray-xembed` (GTK3 `GtkStatusIcon`, own FFI) |

`backend = "auto"`: use `sni` when `org.kde.StatusNotifierWatcher` has an owner on the session bus,
else `xembed`.

## Small sub-programs (Graphen: small programs that do one thing well)

| Program | Does one thing | Talks over |
|---|---|---|
| `gensystray` | the core daemon: config, live items, signals, SNI / AppKit tray | - |
| `gensystray-xembed` | draws one XEmbed tray icon and its menu with GTK3; knows nothing about configs | stdin/stdout, line protocol |
| `gensystray check` / `migrate` | validate / rewrite a config file; never starts a tray | files |
| `gensystray msg` (phase 2) | send `emit` / `refresh` / `reload` to a running daemon | Unix socket, 0600 |

The main binary never links GTK. The xembed helper receives `TrayModel` snapshots as escaped text
records ending in `commit` on stdin (`gensystray_core::proto`) and reports `activate <gen> <idx>` on
stdout. A writer thread per instance does the writes and keeps only the newest snapshot, so a helper that
stops reading never blocks the core. If the helper dies, the daemon reports the error and restarts it
with backoff (1 s doubling to 30 s) and resends the last snapshot. GTK memory exists only on XEmbed desktops, and a GTK fault cannot
corrupt the core.

## Hot reload

Config watcher -> debounce -> read + parse + validate on the loop thread -> `ConfigReplaced(Box<Config>)` ->
`plan_reload(old, new)` (pure) -> kill obsolete runs, unwatch/watch changed dirs, rebuild menu, bump
generation. Instances are matched by name. Live labels are kept for unchanged live items (same command
and interval), reset otherwise. On failure the old config keeps running and the tray shows the error.

## Testing

- config: unit tests per construct, every `examples/*.cfg` parses, round trip `parse(print(c)) == c`,
  fuzz target for the lexer/parser.
- core: unit tests for transitions, emit depth, quoting; golden replay tests (`Vec<Event>` -> `Vec<Effect>`).
- platform: smoke tests on macOS locally and in the Docker/Xvfb image on Linux (SNI via a test watcher,
  XEmbed via a minimal tray host).
- performance: RSS and startup measured against the C build with the same configs, several runs.
