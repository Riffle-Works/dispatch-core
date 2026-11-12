#!/usr/bin/env bash
# One person walks away: close their window, then stop their core, so the
# server sees them go quiet and names another lead. `demo/leave.sh ada`.
# (The app starts its core again on its own, so the window goes first.)

source "$(dirname "$0")/lib.sh"
name=${1:?who leaves: ada or bob}
case "$name" in
  ada) home=$DEMO/alice ;;
  bob) home=$DEMO/bob ;;
  *) echo "ada or bob" >&2; exit 64 ;;
esac
pidfile=$DEMO/app-$name.pid
if [ -f "$pidfile" ]; then
  pid=$(cat "$pidfile")
  if kill -0 "$pid" 2>/dev/null; then kill "$pid"; fi
  rm -f "$pidfile"
fi
as_core "$home" core stop >/dev/null 2>&1 || true
say "$name has left: their window is closed and their core stopped"
note "In about 20 seconds the server names the other core to lead; ask with"
note "  DISPATCH_CORE_HOME=$DEMO/bob DISPATCH_SESSION=demo $CORE call overseer.leads"
