#!/usr/bin/env bash
# Uses an installed Ladybird the way a user does on the first day: server, commands, a shell, the end.
#
#   packaging/smoke.sh VERSION
#
# `ladybirdd` and `lb` come from PATH and have to be of VERSION. Everything happens in a throwaway
# home; no window is opened. The last line is "SMOKE PASS ..." or says what went wrong.
set -euo pipefail
want=${1:?the version that is expected}
LADYBIRD_HOME=$(mktemp -d "${TMPDIR:-/tmp}/lb-smoke.XXXXXX")
export LADYBIRD_HOME LADYBIRD_NO_OSASCRIPT=1 LADYBIRD_NO_NOTIFY=1 SHELL=/bin/bash HISTFILE=/dev/null
unset LADYBIRD_PANE LADYBIRD_SOCKET
server=""
finish() {
    [ -z "$server" ] || kill "$server" 2>/dev/null || true
    case "$LADYBIRD_HOME" in */lb-smoke.??????) rm -rf -- "${LADYBIRD_HOME:?}" ;; esac
}
trap finish EXIT
ok() { echo "ok   $*"; }
bad() { echo "SMOKE FAIL: $*"; exit 1; }

[ "$(lb version)" = "lb $want" ] || bad "lb says \"$(lb version)\", not $want"
[ "$(ladybirdd --version)" = "ladybirdd $want" ] || bad "ladybirdd says \"$(ladybirdd --version)\", not $want"
if command -v ladybird >/dev/null; then
    [ "$(ladybird --version)" = "ladybird $want" ] || bad "ladybird says \"$(ladybird --version)\", not $want"
fi
ok "version $want"

ladybirdd --port 0 >"$LADYBIRD_HOME/d.log" 2>&1 &
server=$!
for _ in $(seq 100); do [ -S "$LADYBIRD_HOME/ladybird.sock" ] && break; sleep 0.1; done
[ -S "$LADYBIRD_HOME/ladybird.sock" ] || bad "the server does not start: $(tail -1 "$LADYBIRD_HOME/d.log")"
ok "server up: $(lb server 2>/dev/null | head -1)"
p=$(lb run -l smoke -- bash -c "echo hello-from-ladybird; uname -sm; exit 7")
lb wait -t 20 smoke >/dev/null && rc=0 || rc=$?
[ "$rc" = 7 ] || bad "exit code $rc of a command that ends with 7"
ok "run + wait (exit 7) pane $p"
text=$(lb capture -b smoke)
case "$text" in *hello-from-ladybird*"$(uname -s)"*) ;; *) bad "capture: $text" ;; esac
ok "capture: $(uname -sm)"
lb run -l sh -- bash >/dev/null
lb send sh "cd /tmp && echo cwd-\$PWD"$'\n'
# (Into a variable: `lb … | grep -q` would end lb with EPIPE under pipefail.)
c=""
for _ in $(seq 100); do c=$(lb capture sh); case "$c" in *cwd-/*tmp*) break ;; esac; sleep 0.1; done
case "$c" in *cwd-/*tmp*) ;; *) bad "an interactive shell does not answer: $c" ;; esac
ok "interactive bash + send"
lb ls >/dev/null || bad "lb ls"
state=$(lb call state.get)
n=$(printf '%s' "$state" | grep -o '"p[0-9]*"' | sort -u | wc -l | tr -d ' ')
[ "$n" -ge 2 ] || bad "state.get lists $n panes"
ok "state.get lists $n panes"
if command -v python3 >/dev/null; then
    up=$(python3 -c 'import json,os,urllib.request
port = json.load(open(os.environ["LADYBIRD_HOME"] + "/server.json"))["port"]
print(json.load(urllib.request.urlopen(f"http://127.0.0.1:{port}/health"))["ok"])') || up=no
    [ "$up" = True ] || bad "HTTP /health"
    ok "HTTP /health"
fi
lb kill-server >/dev/null
for _ in $(seq 100); do [ -e "$LADYBIRD_HOME/server.json" ] || break; sleep 0.1; done
[ ! -e "$LADYBIRD_HOME/server.json" ] || bad "the server does not stop"
wait "$server" || bad "the server ended with $?"
server=""
ok "kill-server cleaned up"

# The sessions are there again after a new start.
ladybirdd --port 0 >"$LADYBIRD_HOME/d.log" 2>&1 &
server=$!
for _ in $(seq 100); do [ -S "$LADYBIRD_HOME/ladybird.sock" ] && break; sleep 0.1; done
lb call state.get | grep -q '"smoke"' || bad "the second start does not know the first one's panes"
lb kill-server >/dev/null
wait "$server" || bad "the server ended with $?"
server=""
ok "restored after a restart"
echo "SMOKE PASS ($want, $(uname -sm))"
