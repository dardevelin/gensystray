#!/usr/bin/env python3
# Prints a com.canonical.dbusmenu GetLayout reply (busctl --json=short) as a tree.
# Writes "<id> <label>" for each top-level item to the file named by argv[1].
import json
import sys

reply = json.load(sys.stdin)["data"]


def walk(node, depth):
    ident, props, kids = node
    p = {k: v["data"] for k, v in props.items()}
    print("  " * depth + f"id={ident} type={p.get('type', 'standard')} label={p.get('label', '')!r} "
          f"enabled={p.get('enabled', True)} children-display={p.get('children-display', '')!r}")
    for k in kids:
        walk(k["data"], depth + 1)


walk(reply[1], 0)
with open(sys.argv[1], "w") as f:
    for k in reply[1][2]:
        f.write(f"{k['data'][0]} {k['data'][1].get('label', {}).get('data', '')}\n")
