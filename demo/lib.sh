# Shared by the demo scripts. Everything lives under $DEMO (default
# /tmp/dispatch-demo); nothing touches ~/.dispatch.

set -euo pipefail

DEMO=${DISPATCH_DEMO_DIR:-/tmp/dispatch-demo}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
CORE_REPO=$(cd "$HERE/.." && pwd)
SERVER_REPO=${DISPATCH_SERVER_REPO:-$CORE_REPO/../dispatch-server}
APP_REPO=${DISPATCH_APP_REPO:-$CORE_REPO/../dispatch-app}
CORE=$CORE_REPO/target/debug/dispatch-core
FAKE=$CORE_REPO/target/debug/dispatch-fake-agent
SERVER=$SERVER_REPO/target/debug/dispatch-server
PORT=${DISPATCH_DEMO_PORT:-7787}
URL=http://127.0.0.1:$PORT

say() { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
note() { printf '    %s\n' "$*"; }

# Build what the demo runs. Incremental, so it is quick after the first time.
build_core() {
  say "Building dispatch-core (first time takes a few minutes)"
  (cd "$CORE_REPO" && cargo build -q --bins)
}

build_server() {
  say "Building dispatch-server"
  (cd "$SERVER_REPO" && cargo build -q -p dispatch-server)
}

# Run the core as one person: `as_core <home> <args…>`, answers as JSON.
as_core() {
  local home=$1
  shift
  DISPATCH_CORE_HOME=$home DISPATCH_SESSION=demo "$CORE" "$@" --json
}

# One field of a JSON answer: `json_get '<python expr on d>'`.
json_get() { python3 -c "import json,sys; d=json.load(sys.stdin); print($1)"; }

# Wait until a command succeeds, up to 60 seconds.
wait_for() {
  local what=$1
  shift
  for _ in $(seq 1 120); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.5
  done
  echo "timed out waiting for $what" >&2
  return 1
}

# A small sample repository with a bare origin, so runs can land.
make_repo() {
  local dir=$1
  rm -rf "$dir" "$dir.origin.git"
  git init -q --bare "$dir.origin.git"
  git init -q -b main "$dir"
  mkdir -p "$dir/src" "$dir/tests"
  cat >"$dir/README.md" <<'EOF'
# pocket-weather

A tiny command line weather client. `pocket-weather <city>` prints today's
forecast.
EOF
  cat >"$dir/src/main.py" <<'EOF'
import sys

from forecast import today


def main() -> None:
    city = " ".join(sys.argv[1:]) or "Lisbon"
    print(today(city))


if __name__ == "__main__":
    main()
EOF
  cat >"$dir/src/forecast.py" <<'EOF'
def today(city: str) -> str:
    return f"{city}: sunny, 21°C"
EOF
  cat >"$dir/tests/test_forecast.py" <<'EOF'
from src.forecast import today


def test_today_names_the_city():
    assert "Porto" in today("Porto")
EOF
  (cd "$dir" && git add . &&
    git -c user.name=Demo -c user.email=demo@example.invalid commit -qm "pocket-weather" &&
    git remote add origin "$dir.origin.git" && git push -q origin main)
}

# A fake agent's script: says what it does, edits a file, commits, taking
# about `seconds` (default 15). Free: no model is called.
# `fake_script <file> <path> <content> <message> [seconds]`.
fake_script() {
  python3 - "$@" <<'EOF'
import json, sys
out, path, content, message = sys.argv[1:5]
seconds = int(sys.argv[5]) if len(sys.argv) > 5 else 15
beat = max(1000, seconds * 1000 // 6)
thoughts = [
    f"Reading the task and the code around {path}.",
    "Looking at how the tests are laid out.",
    f"Planning the change to {path}.",
]
steps = []
for t in thoughts:
    steps += [{"say": t}, {"sleepMs": beat}]
steps += [
    {"say": f"Changing {path}."},
    {"write": path, "content": content},
    {"sleepMs": beat},
    {"say": "Running the tests."},
    {"sleepMs": beat},
    {"commit": message},
    {"say": "Done; ready for review."},
]
json.dump({"work": steps, "cost": 0.0, "turns": 4}, open(out, "w"))
EOF
}

# Start a run on `task` in `project` as `home`: the free fake agent, or real
# Claude Code (Haiku, a few cents) with DISPATCH_DEMO_REAL=1.
start_run() {
  local home=$1 project=$2 task=$3 script=$4
  if [ "${DISPATCH_DEMO_REAL:-}" = 1 ]; then
    as_core "$home" run start "$task" --project "$project" --agent claude \
      --model claude-haiku-5-5 --mode '"acceptEdits"' --max-usd 0.25 | json_get "d['id']"
  else
    as_core "$home" run start "$task" --project "$project" --agent claude \
      --program "$FAKE" --mode '"bypassPermissions"' \
      --env "{\"DISPATCH_FAKE_SCRIPT\":\"$script\"}" | json_get "d['id']"
  fi
}

# Free runs for what the Overseer dispatches: the project names the fake as
# its `claude`, and `script` is what each such run plays (edit a file,
# commit). `free_overseer_runs <repo> <script>`.
free_overseer_runs() {
  local repo=$1 script=$2
  mkdir -p "$repo/.dispatch"
  printf 'runner:\n  agents:\n    claude:\n      program: %s\n' "$FAKE" >"$repo/.dispatch/config.yml"
  (cd "$repo" && git add .dispatch/config.yml &&
    git -c user.name=Demo -c user.email=demo@example.invalid commit -qm "Use the free agent" &&
    git push -q origin main)
  fake_script "$script" src/forecast.py "$(printf 'def today(city: str) -> str:\n    return f"{city}: sunny, 21C (cached)"\n')" \
    "Cache the last forecast" 10
}

# Open a conversation with the Overseer as `home`: the scripted fake
# (demo/overseer-script.json), or real Claude Code (Haiku) with
# DISPATCH_DEMO_REAL=1.
open_overseer() {
  local home=$1
  if [ "${DISPATCH_DEMO_REAL:-}" = 1 ]; then
    as_core "$home" overseer open --agent claude --model claude-haiku-5-5
  else
    as_core "$home" overseer open --agent claude --program "$FAKE" \
      --env "{\"DISPATCH_FAKE_SCRIPT\":\"$HERE/overseer-script.json\"}"
  fi
}

# The board everyone starts with: a milestone, its tasks, and a doc.
seed_board() {
  local home=$1 project=$2
  local m
  m=$(as_core "$home" task create "Offline mode" --project "$project" --kind milestone \
    --body "Forecasts work on a plane." | json_get "d['task']['id']")
  as_core "$home" task create "Cache the last forecast on disk" --project "$project" \
    --parent "$m" --status ready --priority high --writes src/forecast.py \
    --body "Keep the last answer per city in ~/.cache/pocket-weather." >/dev/null
  as_core "$home" task create "Show when a forecast is stale" --project "$project" \
    --parent "$m" --status ready --writes src/main.py \
    --body "Print '(from 3h ago)' when the cached answer is used." >/dev/null
  as_core "$home" task create "Add a --units flag" --project "$project" --status ready \
    --priority medium --writes src/main.py --body "Celsius by default; --units f." >/dev/null
  as_core "$home" task create "Write a man page" --project "$project" --status backlog \
    --priority low >/dev/null
  as_core "$home" task create "Fix the flaky test on CI" --project "$project" --status working \
    --priority urgent --writes tests/test_forecast.py >/dev/null
  as_core "$home" doc create "How forecasts are cached" --project "$project" --body \
    "# Caching

One file per city under \`~/.cache/pocket-weather\`, replaced on every fetch.
A cached answer older than six hours is shown with its age." >/dev/null
  echo "$m"
}

# The app for one person: its own app folder under $DEMO, on that person's
# core. Never ~/.config/dispatch-app. `open_app <core home> <name>`.
APP=$APP_REPO/target/debug/dispatch-app

build_app() {
  if [ ! -d "$APP_REPO" ]; then return 1; fi
  say "Building dispatch-app (first time takes several minutes)"
  (cd "$APP_REPO" && cargo build -q -p dispatch-app)
}

# Run the app, or one of its commands, as one person: `as_app <name> <args…>`.
as_app() {
  local name=$1
  shift
  local home
  home=$(cat "$DEMO/app-$name.core")
  DISPATCH_APP_HOME=$DEMO/app-$name DISPATCH_CORE_HOME=$home DISPATCH_SESSION=demo \
    DISPATCH_CORE_BIN=$CORE "$APP" "$@"
}

open_app() {
  local home=$1 name=$2
  if ! build_app; then
    note "(dispatch-app is not next to this repository; the core runs without it)"
    return 0
  fi
  rm -rf "$DEMO/app-$name" && mkdir -p "$DEMO/app-$name"
  echo "$home" >"$DEMO/app-$name.core"
  say "Opening the app for $name"
  DISPATCH_APP_HOME=$DEMO/app-$name DISPATCH_CORE_HOME=$home DISPATCH_SESSION=demo \
    DISPATCH_CORE_BIN=$CORE nohup "$APP" >"$DEMO/app-$name.log" 2>&1 &
  echo $! >"$DEMO/app-$name.pid"
  wait_for "the $name window" as_app "$name" status
}

# What to try in the modular GUI for one person's app.
app_tips() {
  local name=$1 dir=$DEMO/app-$1
  cat <<EOF
      Every panel is a small JavaScript mod in $dir.
      demo/app.sh $name status           what is on screen, and any errors
      demo/app.sh $name ls               every mod and layout, shipped and yours

      Change a panel live: copy the shipped board and edit it; it redraws on save.
        cp -R $dir/shipped/mods/board $dir/mods/board
        \$EDITOR $dir/mods/board/main.js      (change a title, save, watch)

      Break it on purpose: add a stray '{' and save. The last good panel stays,
      a 'Reload failed' banner shows, and $dir/mods/board.error says where.
      Fix it and the panel comes back.

      Rearrange the window by editing its layout file, or switch layouts:
        cp $dir/shipped/layouts/default.json $dir/layouts/default.json
        demo/app.sh $name run layout.use '{"name": "wide"}'
      cmd-escape always brings back the built-in default layout.

      The guide the app writes for people and agents: $dir/AGENTS.md
EOF
}
