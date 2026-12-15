#!/bin/sh
# Start the cloud core in the foreground. Codex reads its sign-in from a file,
# so `CODEX_AUTH_JSON` (set by `cloud add`) is written there, readable by this user only.
set -eu
mkdir -p "$HOME" "$DISPATCH_CORE_HOME"
if [ -n "${CODEX_AUTH_JSON:-}" ]; then
    umask 077
    mkdir -p "$HOME/.codex"
    chmod 700 "$HOME/.codex"
    tmp="$HOME/.codex/auth.json.tmp.$$"
    printf '%s\n' "$CODEX_AUTH_JSON" > "$tmp"
    chmod 600 "$tmp"
    mv -f "$tmp" "$HOME/.codex/auth.json"
    chmod 600 "$HOME/.codex/auth.json"
fi
exec dispatch-core core run
