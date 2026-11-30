#!/usr/bin/env bash
# Starts the massorca service on the runner for the Android emulator flow (decision 0080, task A11). It listens on
# localhost:7347, which the emulator reaches at 10.0.2.2, and holds the folder project, its workspace and one terminal
# in that workspace, which the flow opens, and a team with one bot and one monthly routine, which the Routines screen lists,
# and a second folder workspace with one agent session, which the Sessions view lists, and a third with one idle shell.
# Later steps read the paths and the CLI location from the job environment.
set -euo pipefail

readonly PORT=7347
readonly PROFILE=e2e
root="${RUNNER_TEMP:?RUNNER_TEMP is not set}"
home="$root/massorca-home"
bin="$GITHUB_WORKSPACE/target/debug/massorca"
project_dir="$root/e2e-folder"
log="$root/massorca-service.log"

mkdir -p "$home" "$project_dir"
chmod 700 "$home"
export MASSORCA_HOME="$home" MASSORCA_PROFILE="$PROFILE" MASSORCA_NO_AUTOSTART=1
cat >> "$GITHUB_ENV" <<EOF
MASSORCA_HOME=$home
MASSORCA_PROFILE=$PROFILE
MASSORCA_NO_AUTOSTART=1
MASSORCA_BIN=$bin
EOF

setsid "$bin" service run --listen "localhost:$PORT" --log-stderr </dev/null >"$log" 2>&1 &

listening=0
for _ in $(seq 1 90); do
  if "$bin" --json server status 2>/dev/null |
    jq -e '[.result.network.listeners[] | select(.state == "listening")] | length > 0' >/dev/null; then
    listening=1
    break
  fi
  sleep 2
done
if [ "$listening" != 1 ]; then
  tail -n 80 "$log" >&2
  echo "the service did not start listening on localhost:$PORT" >&2
  exit 1
fi

project_id="$("$bin" --json project add "$project_dir" --folder --name e2e-folder | jq -r '.result.id')"
test -n "$project_id"
workspace_id="$("$bin" --json workspace create "$project_id" e2e-folder | jq -r '.result.id')"
test -n "$workspace_id"
# One live terminal in bash, so its prompt ends in $, which the flow waits for. The Terminal view opens it at once.
terminal_id="$("$bin" --json terminal create "$workspace_id" --shell /bin/bash | jq -r '.result.id')"
test -n "$terminal_id"
printf 'MASSORCA_E2E_TERMINAL=%s\n' "$terminal_id" >> "$GITHUB_ENV"
# A second folder with one agent session: a shell declared as a kind, so the Sessions view and the read-only session screen
# have a session to show. Its own workspace keeps the e2e-folder terminal the only live terminal there.
agent_dir="$root/e2e-agent"
mkdir -p "$agent_dir" "$home/profiles/$PROFILE/agents/kinds"
cat > "$home/profiles/$PROFILE/agents/kinds/e2e-shell.json" <<'JSON'
{"id":"e2e-shell","name":"E2E shell","icon":"bot","program":["sh"],"args":["-c","while :; do echo e2e-session-alive; sleep 3; done"],"prompt":{"mode":"argv"},"status":{"mechanism":"env-command","events":{"stop":"done"}}}
JSON
agent_project_id="$("$bin" --json project add "$agent_dir" --folder --name e2e-agent | jq -r '.result.id')"
test -n "$agent_project_id"
agent_workspace_id="$("$bin" --json workspace create "$agent_project_id" e2e-agent | jq -r '.result.id')"
test -n "$agent_workspace_id"
session="$("$bin" --json agent start e2e-shell --workspace e2e-agent --title e2e-session)"
session_id="$(jq -r '.result.id' <<<"$session")"
test -n "$session_id"
session_terminal="$(jq -r '.result.terminal_id // empty' <<<"$session")"
test -n "$session_terminal"
# The session prints a line every few seconds, so the phone's read-only view gets live output and does not hang on its
# one snapshot. Its first line is on the host's screen before the flow starts.
for _ in $(seq 1 30); do
  if "$bin" --json terminal screen "$session_terminal" | jq -e '.result.lines | any(test("e2e-session-alive"))' >/dev/null; then
    break
  fi
  sleep 1
done
"$bin" --json terminal screen "$session_terminal" | jq -e '.result.lines | any(test("e2e-session-alive"))' >/dev/null
# A failed flow keeps the server's text of this session's terminal too.
printf 'MASSORCA_E2E_SESSION_TERMINAL=%s\n' "$session_terminal" >> "$GITHUB_ENV"
# A third folder with one idle sh terminal, which the evidence flow attaches to after the main flow passes.
idle_dir="$root/e2e-idle"
mkdir -p "$idle_dir"
idle_project_id="$("$bin" --json project add "$idle_dir" --folder --name e2e-idle | jq -r '.result.id')"
test -n "$idle_project_id"
idle_workspace_id="$("$bin" --json workspace create "$idle_project_id" e2e-idle | jq -r '.result.id')"
test -n "$idle_workspace_id"
idle_terminal="$("$bin" --json terminal create "$idle_workspace_id" --shell /bin/sh | jq -r '.result.id')"
test -n "$idle_terminal"
printf 'MASSORCA_E2E_IDLE_TERMINAL=%s\n' "$idle_terminal" >> "$GITHUB_ENV"
# The routine is due on the 28th at 23:59 UTC, so no run starts while the flow is on screen.
team_id="$("$bin" --json team create e2e-team | jq -r '.result.id')"
test -n "$team_id"
bot_id="$("$bin" --json team bot add e2e-team e2e-bot --agent claude --job 'Checks the e2e folder.' | jq -r '.result.id')"
test -n "$bot_id"
routine_id="$("$bin" --json team routine add e2e-team e2e-routine --bot e2e-bot \
  --prompt 'Check the e2e folder.' --time 23:59 --cadence monthly --month-day 28 --zone UTC \
  | jq -r '.result.id')"
test -n "$routine_id"
echo "service listening on localhost:$PORT with the e2e-folder workspace, its terminal and the e2e-team routine"
