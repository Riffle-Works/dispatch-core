#!/usr/bin/env bash
# Dispatch as a team: a local server, and two people (Ada and Bob), each
# with their own core and their own Overseer, sharing one project through
# the server. Ada asks her Overseer for work; Bob sees her agents beside his
# own Overseer. The server stores only sealed bytes; one core is named the
# Overseer lead and hands over when it goes quiet. Run `demo/stop.sh` when
# done.
#
#   demo/team.sh            free: a scripted stand-in agent, no model calls
#   DISPATCH_DEMO_REAL=1 demo/team.sh   real Claude Code (Haiku, a few cents)

source "$(dirname "$0")/lib.sh"

ADA=$DEMO/alice
BOB=$DEMO/bob
REPO=$DEMO/repos/pocket-weather
BOB_REPO=$DEMO/repos/pocket-weather-bob
JARS=$DEMO/jars

"$HERE/stop.sh" quiet
build_core
build_server
build_app || true
rm -rf "$ADA" "$BOB" "$JARS" "$DEMO/server"
mkdir -p "$ADA" "$BOB" "$JARS" "$DEMO/server" "$DEMO/repos"
# Free: what runs the Overseers dispatch play, named before any core starts
# so each core's environment carries it (the file is written below).
[ "${DISPATCH_DEMO_REAL:-}" = 1 ] || export DISPATCH_FAKE_SCRIPT=$DEMO/dispatched.json

say "Starting the server on $URL (dev sign-in, no GitHub needed)"
DATA_DIR=$DEMO/server/data BIND=127.0.0.1 PORT=$PORT DISPATCH_DEV_LOGIN=1 \
  DISPATCH_SILENCE_MS=15000 DISPATCH_FREE_SEATS=10 PUBLIC_URL=$URL \
  nohup "$SERVER" serve >"$DEMO/server/server.log" 2>&1 &
echo $! >"$DEMO/server.pid"
wait_for "the server" curl -sf "$URL/healthz"

# A person's browser: `web <who> <curl args…>` keeps their cookies.
web() {
  local who=$1
  shift
  curl -s -c "$JARS/$who" -b "$JARS/$who" "$@"
}

# Sign a core in: run `server login`, approve its code as `who` on the site.
sign_in() {
  local home=$1 who=$2 team=$3
  local out=$DEMO/login-$who.out
  DISPATCH_CORE_HOME=$home DISPATCH_SESSION=demo "$CORE" server login "$URL" \
    --client "$who-laptop" >"$out" 2>&1 &
  local login=$!
  wait_for "a sign-in code" grep -q "code" "$out"
  local code
  code=$(head -1 "$out" | sed 's/\.$//' | awk '{print $NF}')
  web "$who" -o /dev/null -X POST "$URL/device" \
    --data-urlencode "code=$code" --data-urlencode "team=$team" --data-urlencode "action=approve"
  wait "$login"
  as_core "$home" machine add team --server "$URL" >/dev/null
  wait_for "$who's link to the server" bash -c \
    "DISPATCH_CORE_HOME=$home DISPATCH_SESSION=demo '$CORE' machine list --json | grep -q '\"state\":\"up\"'"
}

say "Ada signs in on the website and makes a team"
web ada -o /dev/null "$URL/auth/dev?login=ada&next=/"
team_url=$(web ada -o /dev/null -w '%{redirect_url}' -X POST "$URL/teams" --data-urlencode "name=Pocket")
TEAM=${team_url##*/teams/}
TEAM=${TEAM%%[/?#]*}

say "Ada signs her core in and founds the team's keys"
sign_in "$ADA" ada "$TEAM"
KEYS=$(as_core "$ADA" team found --machine team --name ada | json_get "d['team']")

say "Ada shares pocket-weather with the team"
make_repo "$REPO"
if [ "${DISPATCH_DEMO_REAL:-}" != 1 ]; then
  # Free: runs the Overseers dispatch use the fake as `claude` (see solo.sh).
  free_overseer_runs "$REPO" "$DEMO/dispatched.json"
fi
as_core "$ADA" project add "$REPO" --name pocket-weather >/dev/null
seed_board "$ADA" pocket-weather >/dev/null
SEALED=$(as_core "$ADA" project share pocket-weather --team "$KEYS" | json_get "d['home']['project']")

say "Bob takes Ada's invite, signs his core in, and joins the keys"
join=$(web ada -X POST "$URL/teams/$TEAM/invites" | grep -o '/join/[^<"]*' | head -1)
web bob -o /dev/null "$URL/auth/dev?login=bob&next=$join"
web bob -o /dev/null -X POST "$URL$join"
sign_in "$BOB" bob "$TEAM"
link=$(as_core "$ADA" team invite "$KEYS" | json_get "d['link']")
as_core "$BOB" team join "$link" --name bob >/dev/null
rm -rf "$BOB_REPO" && git clone -q "$REPO.origin.git" "$BOB_REPO"
as_core "$BOB" project link --machine team --project "$SEALED" --path "$BOB_REPO" \
  --name pocket-weather --team "$KEYS" >/dev/null
wait_for "Bob to see the board" bash -c \
  "DISPATCH_CORE_HOME=$BOB DISPATCH_SESSION=demo '$CORE' task list --project pocket-weather --json | grep -q 'Add a --units flag'"

say "Ada and Bob each open a conversation with their own Overseer"
open_overseer "$ADA" >/dev/null
open_overseer "$BOB" >/dev/null

# The windows next, so Ada's agent is seen working from the start.
open_app "$ADA" ada "Ada's Dispatch"
open_app "$BOB" bob "Bob's Dispatch"

say "Ada starts an agent on the flaky test; Bob will see it working"
run=$(live_agent "$ADA")

cat <<EOF

$(say "Team demo is running")
    Two windows, each opening on its person's own Overseer: Ada's and Bob's.

    1. In Ada's window, click the Overseer box, type   add offline mode   and
       press Enter. Her Overseer plans a milestone on the shared
       pocket-weather board and sends an agent on its first task.
    2. In Bob's window: the new tasks reach his board through the server, and
       Ada's agents show under Sessions, in Teammates (read-only: they run on
       her machine). His Overseer is his own: what he asks it for is his, and
       it flags only what waits on him. Its header says which core leads
       pocket-weather's Overseer work (the server names one).
    3. Back in Ada's window, her agent asks to run the tests: approve it under
       Needs you. When it is ready, type   merge it   in her Overseer box.

    Watch the lead hand over: Ada walks away (her window closes and her core
    stops), and about 20 seconds later Bob's header says his core leads.
      demo/leave.sh ada

    Under the hood, as Bob in another terminal:
      export DISPATCH_CORE_HOME=$BOB DISPATCH_SESSION=demo
      $CORE task list --project pocket-weather      # Ada's board, synced
      $CORE session list                            # Ada's agents, read-only
      $CORE run log $run                       # Ada's run, read through the server
      $CORE task create "Bob's idea" --project pocket-weather
      $CORE overseer say "what needs me?"           # Bob's own Overseer
      $CORE call overseer.leads                     # which core leads the Overseer

    Server:     $URL   (the website: sign in as anyone at $URL/auth/dev?login=ada)
    Ada's core: $ADA
    Bob's core: $BOB

    What the server keeps (sealed; no task titles in it):
      grep -r "flaky test" $DEMO/server/data || echo "not readable by the server"

    The modular GUI:
$(app_tips bob)

    Stop everything: demo/stop.sh
EOF
