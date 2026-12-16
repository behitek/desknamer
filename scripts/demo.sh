#!/bin/bash
# Live demo: runs DeskNamer (simulated backend) under a private D-Bus session
# and drives it through the panel API + gdbus, exactly like a user would.
set -e
cd "$(dirname "$0")/.."

BIN=${BIN:-./target/release/desknamer}
[ -x "$BIN" ] || BIN=./target/debug/desknamer
PORT=${PORT:-8799}
export DESKNAMER_CONFIG=${DESKNAMER_CONFIG:-/tmp/desknamer-demo-config.json}
rm -f "$DESKNAMER_CONFIG"

run_demo() {
  "$BIN" simulate --port "$PORT" > /tmp/desknamer-demo.log 2>&1 &
  APP_PID=$!
  for _ in $(seq 1 20); do
    curl -s -o /dev/null "http://127.0.0.1:$PORT/api/health" && break
    sleep 0.5
  done

  echo "=== desknamer log ==="; cat /tmp/desknamer-demo.log
  echo; echo "=== 1. panel health ==="
  curl -s "http://127.0.0.1:$PORT/api/health"; echo
  echo "=== 2. snapshot ==="
  curl -s "http://127.0.0.1:$PORT/api/snapshot" | python3 -c \
    "import json,sys; d=json.load(sys.stdin); print('backend:', d['backend']); print('menubar_label:', d['menubar_label']); [print(' ', x['index']+1, x['name'], x['emoji'], '(active)' if x['active'] else '') for x in d['desktops'][:4]]"
  echo "=== 3. rename via API ==="
  curl -s -X POST -H "Content-Type: application/json" \
    -d '{"desktop_id":"sim-disp-1-0","name":"Client work","emoji":"🗂️"}' \
    "http://127.0.0.1:$PORT/api/rename" | python3 -c \
    "import json,sys; d=json.load(sys.stdin); print('ok:', d['ok'], '| menu bar now:', d['snapshot']['menubar_label'])"
  echo "=== 4. switch via API ==="
  curl -s -X POST -H "Content-Type: application/json" \
    -d '{"desktop_id":"sim-disp-2-2"}' \
    "http://127.0.0.1:$PORT/api/switch" | python3 -c \
    "import json,sys; d=json.load(sys.stdin); print('ok:', d['ok'], '| active display:', d['snapshot']['active_display_id'], '| menu bar:', d['snapshot']['menubar_label'])"
  echo "=== 5. tray on the session bus (gdbus) ==="
  SNI=$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.ListNames 2>/dev/null \
        | grep -o 'org.freedesktop.StatusNotifierItem-[0-9-]*' | head -1)
  echo "SNI bus name: $SNI"
  echo "--- Title property (follows the switch):"
  gdbus call --session --dest "$SNI" --object-path /StatusNotifierItem \
    --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem Title
  echo "--- dbusmenu GetLayout (labels):"
  gdbus call --session --dest "$SNI" --object-path /MenuBar \
    --method com.canonical.dbusmenu.GetLayout -- 0 -1 '[]' 2>/dev/null \
    | grep -oE "'[^']*(Client work|Launch at Login|Quit DeskNamer|Rename Spaces|Desktop 2)[^']*'" | sort -u
  echo "=== 6. persisted config ==="
  cat "$DESKNAMER_CONFIG"

  kill $APP_PID 2>/dev/null || true
  wait $APP_PID 2>/dev/null || true
  echo; echo "DEMO COMPLETE"
}

if [ -n "$DBUS_SESSION_BUS_ADDRESS" ]; then
  run_demo
else
  exec dbus-run-session -- "$0" "$@"
fi
