# Performance measurements

All numbers below are from macOS. **There are no Linux measurements yet** (SNI, XEmbed helper); the
Linux targets in DESIGN.md are not verified.

Method: start the binary with a config, wait 3 s, read RSS with `ps -o rss=`, kill it; 5 runs each.
Same machine (Apple Silicon, macOS 27.3), same config. Numbers are KiB. Variance between runs is large on
macOS (shared framework pages), so compare ranges, not single runs.

| build | config | runs (KiB) |
|---|---|---|
| C v2.6.0 (GTK3, `make`) | examples/single.cfg | 58448 65568 68928 58464 57440 |
| v3 alpha (release, AppKit) | examples/single.cfg | 51376 53472 64288 63168 51264 |
| v3 alpha (release, AppKit) | examples/live_on_blocks.cfg (11 live items) | 52304 53184 53776 51968 50912 |
| C v2.6.0 | examples/live_on_blocks.cfg | 58560 59312 58784 58848 59008 |

RSS on macOS counts shared framework pages, so it mostly measures AppKit/GTK. The physical footprint
(`footprint <pid>`, private dirty memory) is the fairer number:

| build | single.cfg | live_on_blocks.cfg |
|---|---|---|
| v3 alpha (AppKit) | 21, 20, 20 MB | 20, 21, 21 MB |
| C v2.6.0 (GTK3) | 25, 24, 24 MB | 25, 25, 25 MB |

Most of the v3 footprint is AppKit's own (a bare NSStatusItem demo is 17–19 MB). Binary: v3 807 KB
(self-contained, LTO, stripped); v2 264 KB plus the GTK3 dylib stack. Idle CPU: 0.0 % for v3.
