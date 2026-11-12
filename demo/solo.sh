#!/usr/bin/env bash
# Dispatch as one developer on one machine: a core, a sample project with a
# board, an agent working live, a finished run waiting for review, and the
# app. Run `demo/stop.sh` when done.
#
#   demo/solo.sh            free: a scripted stand-in agent, no model calls
#   DISPATCH_DEMO_REAL=1 demo/solo.sh   real Claude Code (Haiku, a few cents)

source "$(dirname "$0")/lib.sh"

HOME_DIR=$DEMO/solo
REPO=$DEMO/repos/pocket-weather

"$HERE/stop.sh" quiet
build_core
build_app || true
rm -rf "$HOME_DIR" && mkdir -p "$HOME_DIR" "$DEMO/repos"

say "Making a sample project: pocket-weather"
make_repo "$REPO"
if [ "${DISPATCH_DEMO_REAL:-}" != 1 ]; then
  # Free: runs the Overseer dispatches use the fake as `claude`, playing
  # the script the core's environment names.
  free_overseer_runs "$REPO" "$HOME_DIR/dispatched.json"
  export DISPATCH_FAKE_SCRIPT=$HOME_DIR/dispatched.json
fi
as_core "$HOME_DIR" project add "$REPO" --name pocket-weather >/dev/null
seed_board "$HOME_DIR" pocket-weather >/dev/null

# The window first, so the agents below are seen working from the start.
open_app "$HOME_DIR" solo

say "Starting an agent on 'Cache the last forecast on disk'"
cache=$(as_core "$HOME_DIR" task list --project pocket-weather |
  json_get "next(t['id'] for t in d['tasks'] if t['fields']['title'].startswith('Cache'))")
fake_script "$HOME_DIR/cache.json" src/forecast.py "$(cat <<'EOF'
import json
import pathlib
import time

CACHE = pathlib.Path.home() / ".cache" / "pocket-weather"


def today(city: str) -> str:
    answer = f"{city}: sunny, 21°C"
    CACHE.mkdir(parents=True, exist_ok=True)
    (CACHE / f"{city}.json").write_text(json.dumps({"at": time.time(), "text": answer}))
    return answer
EOF
)" "Cache the last forecast per city" 120
live=$(start_run "$HOME_DIR" pocket-weather "$cache" "$HOME_DIR/cache.json")

say "Starting a second agent on 'Add a --units flag' (it will wait for review)"
units=$(as_core "$HOME_DIR" task list --project pocket-weather |
  json_get "next(t['id'] for t in d['tasks'] if t['fields']['title'].startswith('Add a --units'))")
fake_script "$HOME_DIR/units.json" src/main.py "$(cat <<'EOF'
import argparse

from forecast import today


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("city", nargs="*", default=["Lisbon"])
    parser.add_argument("--units", choices=["c", "f"], default="c")
    args = parser.parse_args()
    print(today(" ".join(args.city)))


if __name__ == "__main__":
    main()
EOF
)" "Add a --units flag"
review=$(start_run "$HOME_DIR" pocket-weather "$units" "$HOME_DIR/units.json")

say "Opening a conversation with the Overseer"
open_overseer "$HOME_DIR" >/dev/null

cat <<EOF

$(say "Solo demo is running")
    Core home:  $HOME_DIR
    Project:    $REPO

    Try, in another terminal (or use the app):
      export DISPATCH_CORE_HOME=$HOME_DIR DISPATCH_SESSION=demo
      $CORE task list --project pocket-weather
      $CORE session list
      $CORE run log $live            # the live agent's log
      $CORE run get $review          # becomes 'ready' in ~20s
      $CORE run merge $review        # land it on the sample repo's main
      git -C $REPO.origin.git log --oneline main

    Talk to the Overseer (scripted and free unless DISPATCH_DEMO_REAL=1):
      $CORE overseer say "add offline mode"   # plans it and dispatches an agent
      $CORE overseer conversation              # what it said, and its reports
      $CORE overseer attention                 # what waits on you
      $CORE overseer say "merge it"            # once it flags a run ready

    The modular GUI:
$(app_tips solo)

    Stop everything: demo/stop.sh
EOF
