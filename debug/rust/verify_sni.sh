#!/bin/bash
# Inside the container: SNI smoke test on a private session bus.
set -euo pipefail
exec dbus-run-session -- bash -s <<'INNER'
set -euo pipefail
DEMO=/target/release/examples/linux_tray_demo
step() { echo; echo "--- $*"; }

step "host_available without a watcher"
timeout 5 $DEMO sni > /tmp/nowatcher.log 2>&1 & sleep 1; head -1 /tmp/nowatcher.log; kill %1 2>/dev/null || true; wait 2>/dev/null || true

python3 /src/debug/rust/sni_watcher.py & sleep 1
$DEMO sni > /tmp/demo.log 2>&1 &
PID=$!
sleep 2
cat /tmp/demo.log

step "bus names"
busctl --user list --no-pager | awk '/StatusNotifier/ {print $1, $2, $3}'
NAME=$(busctl --user list --no-pager | awk '/org.kde.StatusNotifierItem-/ {print $1; exit}')
busctl --user get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems

step "item properties ($NAME)"
for p in Id Title Status IconName IconThemePath ItemIsMenu Menu ToolTip; do
    printf '%-14s ' "$p"; busctl --user get-property "$NAME" /StatusNotifierItem org.kde.StatusNotifierItem "$p"
done

step "dbusmenu layout"
busctl --user --json=short -- call "$NAME" /MenuBar com.canonical.dbusmenu GetLayout iias 0 -1 0 \
  | python3 /src/debug/rust/dbusmenu_layout.py /tmp/ids
ID=$(awk '/First action/ {print $1}' /tmp/ids)

step "click 'First action' (dbusmenu id $ID) via Event"
busctl --user call "$NAME" /MenuBar com.canonical.dbusmenu Event isvu "$ID" clicked s "" 0
sleep 0.5
grep '^click' /tmp/demo.log || { echo "FAIL: no click"; exit 1; }

step "AboutToShow on the root menu -> MenuOpened"
busctl --user call "$NAME" /MenuBar com.canonical.dbusmenu AboutToShow i 0
sleep 0.3
grep 'MenuOpened' /tmp/demo.log || { echo "FAIL: AboutToShow did not reach the core channel"; exit 1; }

step "bar text leads the title and the tooltip"
busctl --user get-property "$NAME" /StatusNotifierItem org.kde.StatusNotifierItem Title | tee /tmp/title
# busctl prints the em dash as octal escapes
grep -q '^s "0 .*gensystray demo"$' /tmp/title || { echo "FAIL: bar text not in Title"; exit 1; }
busctl --user get-property "$NAME" /StatusNotifierItem org.kde.StatusNotifierItem ToolTip | tee /tmp/tip
grep -q '"0" "demo tooltip 0"$' /tmp/tip || { echo "FAIL: bar text is not the tooltip title"; exit 1; }

step "Activate (left click): with ItemIsMenu=true ksni leaves Activate out, so hosts open the menu"
busctl --user call "$NAME" /StatusNotifierItem org.kde.StatusNotifierItem Activate ii 0 0 2>&1 || true
sleep 0.3; echo "clicks so far: $(grep -c '^click' /tmp/demo.log)"

step "RSS of the SNI demo process (idle, 1 tray)"
grep -E 'VmRSS|Threads' /proc/$PID/status
kill $PID

step "live updates: DEMO_TICK=1 changes a label and the tooltip every second; file icon"
magick -size 32x32 xc:red /tmp/red.png
DEMO_TICK=1 DEMO_ICON=/tmp/red.png $DEMO sni > /tmp/tick.log 2>&1 &
TPID=$!
sleep 2
NAME=$(busctl --user list --no-pager | awk '/org.kde.StatusNotifierItem-/ && $2 == '"$TPID"' {print $1; exit}')
for p in IconThemePath IconName; do
    printf '%-14s ' "$p"; busctl --user get-property "$NAME" /StatusNotifierItem org.kde.StatusNotifierItem "$p"
done
for i in 1 2; do
    busctl --user --json=short -- call "$NAME" /MenuBar com.canonical.dbusmenu GetLayout iias 0 -1 0 \
      | python3 /src/debug/rust/dbusmenu_layout.py /tmp/ids2 | grep Live
    busctl --user get-property "$NAME" /StatusNotifierItem org.kde.StatusNotifierItem ToolTip
    sleep 2
done
kill $TPID
INNER
