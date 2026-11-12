#!/usr/bin/env bash
# Dispatch as one developer on one machine: you talk to your Overseer, it
# plans and sends agents, and it flags you down when something needs you.
# A core, a sample project with a small board, one agent already working,
# a conversation with the Overseer, and the app open on it. Run
# `demo/stop.sh` when done.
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
  # the script the core's environment names (it asks you to approve
  # running the tests).
  free_overseer_runs "$REPO" "$HOME_DIR/dispatched.json"
  export DISPATCH_FAKE_SCRIPT=$HOME_DIR/dispatched.json
fi
as_core "$HOME_DIR" project add "$REPO" --name pocket-weather >/dev/null
seed_board "$HOME_DIR" pocket-weather

say "Opening a conversation with the Overseer"
open_overseer "$HOME_DIR" >/dev/null

# The window next, so the agent below is seen working from the start.
open_app "$HOME_DIR" solo

say "Starting an agent on 'Fix the flaky test on CI'"
live=$(live_agent "$HOME_DIR")

cat <<EOF

$(say "Solo demo is running")
    The window opens on your Overseer. Beside it is what is happening: the
    board (pocket-weather's tasks) over the sessions (one agent is already
    working on the flaky test).

    1. Click the Overseer box at the bottom, type   add offline mode   and
       press Enter. It plans a milestone with three tasks (watch them land
       on the board) and sends an agent on the first (watch it in Sessions).
    2. The agent asks to run the tests. The Overseer flags you down: a Flag
       line in the conversation, a sound and a toast, and the request under
       "Needs you". Click approve. A tool approval is yours alone: the
       Overseer will not answer it for you, even if you tell it to.
    3. The agent finishes and its checks pass, and the Overseer flags you
       again. With GitHub it would open a pull request; the demo has none,
       so the run waits to merge here. Type   merge it   and it lands on
       the milestone's branch in the demo's checkout (its tasks land there,
       then the milestone on main):
         git -C $REPO log --oneline --branches

    Free by default: the Overseer plays demo/overseer-script.json and the
    agents it sends are the stand-in. With DISPATCH_DEMO_REAL=1 both are real
    Claude Code, the Overseer on Haiku; ask it to use claude-haiku-5-5 for
    the agents it sends too.

    Under the hood, the same through the core's command line:
      export DISPATCH_CORE_HOME=$HOME_DIR DISPATCH_SESSION=demo
      $CORE overseer say "add offline mode"
      $CORE overseer conversation              # what it said, and its flags
      $CORE overseer attention                 # what waits on you
      $CORE overseer answer --item <id> --choice approve
      $CORE overseer say "merge it"
      $CORE task list --project pocket-weather
      $CORE session list
      $CORE run log $live            # the working agent's log
      git -C $REPO.origin.git log --oneline --branches

    The modular GUI:
$(app_tips solo)

    Stop everything: demo/stop.sh
EOF
