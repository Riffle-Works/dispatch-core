#!/usr/bin/env bash
# Stop everything a demo started: every demo core, the demo server and the
# app. Leaves the files under $DEMO so you can look at them afterwards.

source "$(dirname "$0")/lib.sh"

quiet=${1:-}
[ -z "$quiet" ] && say "Stopping the demo"

for home in "$DEMO"/solo "$DEMO"/alice "$DEMO"/bob; do
  if [ -d "$home" ] && [ -x "$CORE" ]; then
    # Agents' terminals outlive their core on purpose; a demo ends them.
    for t in $(as_core "$home" terminal list 2>/dev/null |
      json_get "' '.join(t['id'] for t in d['terminals'])" 2>/dev/null); do
      as_core "$home" terminal kill "$t" >/dev/null 2>&1 || true
    done
    as_core "$home" core stop >/dev/null 2>&1 || true
  fi
done

for pidfile in "$DEMO"/server.pid "$DEMO"/app-*.pid; do
  [ -f "$pidfile" ] || continue
  pid=$(cat "$pidfile")
  if kill -0 "$pid" 2>/dev/null; then kill "$pid" 2>/dev/null || true; fi
  rm -f "$pidfile"
done

[ -z "$quiet" ] && say "Stopped. Files are still under $DEMO."
exit 0
