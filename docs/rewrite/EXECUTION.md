# How gensystray 3 runs

Four views of the program as built: the moving parts, one turn of the event loop, the life of a
live item, and a config reload. The names are the real ones in the code. See
[DESIGN.md](DESIGN.md) for the reasons behind the design and [graphen-notes.md](graphen-notes.md)
for the rules it follows.

## 1. Parts and threads

One thread owns the state and runs the loop. Everything that waits (processes, files, the tray
toolkit, stdin) lives in an endpoint that sends `Input` messages into one channel. The core
never does I/O: it returns `Effect`s, and the loop carries them out.

```mermaid
flowchart LR
  subgraph proc["gensystray process"]
    direction LR
    subgraph loop["main thread: core_loop (run.rs)"]
      ST["State::on_event(now, Event) → Vec&lt;Effect&gt;<br/>(gensystray-core, pure)"]
      EX["carry out effects"]
      ST --> EX
    end
    CH[["mpsc channel of Input"]]
    RUN["Runner (runner.rs)<br/>one waiter thread per run,<br/>one reader per pipe"]
    FS["FsWatcher (notify crate)<br/>+ list / read threads (fs.rs)"]
    IN["stdin thread<br/>(log backend only)"]
    TR["Tray backend<br/>macOS: NSStatusItem on the main thread<br/>Linux: SNI (ksni) thread"]
    CH --> ST
    EX -- "Spawn / Kill" --> RUN
    EX -- "List / Watch / ReadFile" --> FS
    EX -- "Show / Remove" --> TR
    RUN -- "ProcessExited" --> CH
    FS -- "DirListed / FsChanged / FileRead / ConfigFileChanged" --> CH
    TR -- "MenuActivated / MenuOpened" --> CH
    IN -- "click / open / wake / quit" --> CH
  end
  XH["gensystray-xembed helper process<br/>(GTK, i3 and older panels)"]
  TR <-. "line protocol on stdin/stdout<br/>(writer thread: a stuck helper never blocks)" .-> XH
  CMD["user commands<br/>own process group, 64 KiB output cap"]
  RUN --> CMD
```

## 2. One turn of the loop

The loop waits until the next input or the core's next deadline, whichever comes first. Timers,
the config debounce and wake detection are checked on every turn, so a busy channel cannot starve
them.

```mermaid
sequenceDiagram
  autonumber
  participant L as core_loop
  participant C as Channel
  participant S as State (core)
  participant E as Endpoints
  L->>C: recv_timeout(until state.next_wakeup())
  alt an input arrived
    C-->>L: Input::Core(event)
    L->>S: on_event(now, event)
  else wall clock jumped 5 s past monotonic time
    L->>S: on_event(now, Woke)
  else timeout
    Note over L: nothing received
  end
  L->>L: runner.expire(now) (kill runs past their timeout)
  opt config file changed and the 150 ms debounce is over
    L->>L: load and validate the file
    L->>S: on_event(now, ConfigReplaced or ConfigFailed)
  end
  opt a core deadline is due
    L->>S: on_event(now, Deadline)
  end
  S-->>L: effects (Spawn, Show, List, Log, ...)
  L->>E: carry out each effect in order
  Note over S: inside on_event: handle the event,<br/>start queued runs while slots are free (cap 16),<br/>render every instance, Show only what changed
```

## 3. A live item

Each live item has at most one run at a time, counted in `inflight`. A tick that comes while a
run is still going is skipped. Captured runs wait in the core's queue when 16 are already running.
A run whose exit never arrives is given up 5 s after its timeout.

```mermaid
stateDiagram-v2
  [*] --> Waiting: config loaded (due = now)
  Waiting --> Running: Deadline, due ≤ now<br/>(spawn update_label, update_tray_icon,<br/>update_tooltip and command)
  Waiting --> Waiting: MenuOpened (refresh_on open) or Woke<br/>sets due = now
  Running --> Queued: 16 captured runs already in flight
  Queued --> Running: a slot frees (FIFO)
  Running --> Running: Deadline while inflight > 0<br/>(skipped, rescheduled)
  Running --> Judged: ProcessExited for the label run
  Running --> Judged: no exit 5 s after timeout<br/>(Kill, counted as TimedOut)
  Judged --> Waiting: label decided, due = now + refresh
  state Judged {
    [*] --> Match
    Match: first matching on-block<br/>(exit N, output, timeout, error)
    Match --> Fire: match changed since last time
    Match --> Label: same match as last time
    Fire: run its command, notify, emit,<br/>set or restore tray_icon
    Fire --> Label
    Label: block label, or output,<br/>or keep the last good label on failure
    Label --> [*]: emit the item's signal if the text changed
  }
```

## 4. A config reload

The file is read and validated outside the core. The core receives a whole new config, or the
reason it failed.

```mermaid
flowchart TD
  A["file saved (FsWatcher)"] --> B["150 ms debounce"]
  B --> C["load(): lexer → AST → lower → Config + warnings"]
  C -->|errors| F["Event::ConfigFailed(lines)"]
  C -->|ok| R["Event::ConfigReplaced { config, warnings }"]
  F --> F1{"any instance running?"}
  F1 -->|no| F2["error tray: ⚠ Config error,<br/>the messages, Open config file"]
  F1 -->|yes| F3["keep the running config;<br/>error icon and messages on top of its menu"]
  R --> S{"same meaning as the running config?"}
  S -->|yes| S1["nothing to do (comments or spacing changed)"]
  S -->|no| G["remember the old config for Undo (60 s);<br/>generation + 1"]
  G --> K["Kill captured runs and forget them;<br/>clear the queue; Unwatch everything"]
  K --> M["build instances again, matched by name:<br/>unchanged live items keep label and schedule;<br/>unchanged populates keep their entries;<br/>an error tray hands its id to the first instance"]
  M --> N["Remove instances that are gone;<br/>render; Show what changed"]
  N --> O["late exits and clicks from the old generation<br/>are dropped by the generation check"]
```
