# Keeps the core on this box running without anyone connected: started when
# the box starts, and again if it crashes. A systemd service of the user's
# own, so nothing here needs root. Prints one line, `kept=<how>`.
set -u
[ "$(uname -s)" = Linux ] || { echo "kept=mac"; exit 0; }
command -v systemctl >/dev/null 2>&1 || { echo "kept=no-systemd"; exit 0; }
XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export XDG_RUNTIME_DIR
# Without lingering, the user's services end with their last login.
linger=yes
loginctl enable-linger >/dev/null 2>&1 || linger=no
tries=0
until systemctl --user show-environment >/dev/null 2>&1; do
    tries=$((tries + 1))
    [ "$tries" -lt 10 ] || { echo "kept=no-systemd"; exit 0; }
    sleep 0.5
done
set -e
dir="$HOME/.config/systemd/user"
unit="$dir/dispatch-core.service"
mkdir -p "$dir"
{
    cat <<'UNIT'
[Unit]
Description=Dispatch core (written by `dispatch-core cloud add`)

[Service]
# Agents run in programs of their own that outlive a core's restart.
KillMode=process
Restart=on-failure
RestartSec=5
UNIT
    # The same tools and folders as over SSH, where setup looked for them.
    for name in PATH XDG_DATA_HOME DISPATCH_CORE_HOME; do
        eval "value=\${$name:-}"
        [ -z "$value" ] || printf 'Environment="%s=%s"\n' "$name" "$(printf '%s' "$value" | sed 's/[\\"]/\\&/g; s/%/%%/g')"
    done
    cat <<'UNIT'
ExecStart=/bin/sh -c 'f="$$HOME/.config/dispatch/cloud.env"; [ ! -f "$$f" ] || . "$$f"; d="$${DISPATCH_CORE_HOME:-$${XDG_DATA_HOME:-$$HOME/.local/share}/dispatch/core}/default"; mkdir -p "$$d" && chmod 700 "$$d"; exec "$$HOME/.local/bin/dispatch-core" core run 2>>"$$d/core.log"'

[Install]
WantedBy=default.target
UNIT
} > "$unit.tmp.$$"
mv -f "$unit.tmp.$$" "$unit"
systemctl --user daemon-reload
# A core someone's connection started may be up already: the service then
# ends at once and takes over at the next start.
systemctl --user enable --now dispatch-core.service >/dev/null
[ "$linger" = yes ] && echo "kept=always" || echo "kept=while-signed-in"
