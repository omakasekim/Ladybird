# shellcheck shell=bash
# Ladybird adapter for bench/baselines/*.sh (contract: bench/baselines/lib.sh, above load_adapter).
# Usage: bench/baselines/run_all.sh bench/adapters/ladybird.sh
#
# Ladybird is a GUI (ladybird) + a server (ladybirdd, owns the PTYs and parses VT) + the lb CLI.
# Like the Rex adapter we drive it with its own CLI: the GUI shows the server's active session,
# `lb run` / `lb split` put commands in on-screen panes. Everything runs in a private
# LADYBIRD_HOME under the bench work dir with a bench init.lua, so the user's ~/.ladybird,
# config and sessions are never touched. Only processes we started are signalled.
LADYBIRD_APP="${LADYBIRD_APP:-$LADYBIRD_ROOT/dist/Ladybird.app}"
LB_BIN="$LADYBIRD_APP/Contents/MacOS/lb"
GUI_BIN="$LADYBIRD_APP/Contents/MacOS/ladybird"
SRV_BIN="$LADYBIRD_APP/Contents/MacOS/ladybirdd"
A_OWNER="Ladybird"
A_PID=""

# Short path: Unix socket paths must stay under ~104 bytes.
LB_HOME="${LB_BENCH_HOME:-/tmp/lbbench-home}"
# Never let a query start a server behind our back: the GUI starts it.
lbc() { LADYBIRD_HOME="$LB_HOME" LADYBIRD_NO_AUTOSTART=1 "$LB_BIN" "$@"; }

a_version() {
  echo "Ladybird $(defaults read "$LADYBIRD_APP/Contents/Info.plist" CFBundleShortVersionString 2>/dev/null || echo '?')"
}

# Launch as a user would (`open -n`), with the private home and the zsh -f wrapper in its env.
_lb_open() {
  open -n "$LADYBIRD_APP" --env "LADYBIRD_HOME=$LB_HOME" --env "SHELL=$LB_HOME/bin/zsh"
}
_lb_gui_pid() { pgrep -f "^$GUI_BIN" | head -1 || true; }
_lb_srv_pid() { pgrep -f "^$SRV_BIN" | head -1 || true; }

a_prepare() {
  [[ -x "$LB_BIN" ]] || { log "no $LADYBIRD_APP; run scripts/bundle-macos.sh"; return 1; }
  mkdir -p "$LB_HOME"
  # Parity with the other adapters: cursor blink off, and pane shells are /bin/zsh -f. The server
  # starts $SHELL for default panes, so $SHELL points at a wrapper named zsh that adds -f.
  cat >"$LB_HOME/init.lua" <<'LUA'
ladybird.set { cursor_blink = false }
LUA
  mkdir -p "$LB_HOME/bin"
  printf '#!/bin/sh\nexec /bin/zsh -f "$@"\n' >"$LB_HOME/bin/zsh"
  chmod +x "$LB_HOME/bin/zsh"
}

# Start the GUI (which starts the server) if it is not running; wait for the socket.
_lb_ensure() {
  if [[ -z "$(_lb_gui_pid)" ]]; then
    _lb_open
  fi
  for _ in $(seq 1 400); do
    lbc server status >/dev/null 2>&1 && break
    sleep 0.025
  done
  A_PID="$(_lb_gui_pid)"
  lbc ls --json | jq -e '.sessions | length > 0' >/dev/null 2>&1 || lbc new lbbench >/dev/null
}

a_launch() {
  _lb_ensure
  if [[ $# -ge 1 ]]; then
    lbc run --split tab -- /bin/sh "$1" >/dev/null
  fi
}

a_run_wait() {
  _lb_ensure
  lbc run --split tab --wait -- /bin/sh "$1" >/dev/null 2>&1 || true
  # Close the finished tab so runs do not accumulate scrollback.
  local p
  p=$(lbc ls --json | jq -r '[.panes[] | select(.exit_code != null)] | .[].id')
  for x in $p; do lbc close "$x" >/dev/null 2>&1 || true; done
}

a_open_panes() {
  local n="$1" i first
  _lb_ensure
  first=$(lbc run --split tab --json -- /bin/zsh -f | jq -r '.pane.id')
  for ((i = 1; i < n; i++)); do
    if ((i % 2)); then lbc split "$first" -d right -- /bin/zsh -f >/dev/null
    else lbc split "$first" -d below -- /bin/zsh -f >/dev/null; fi
  done
  sleep 1.0
}

a_pids() {
  { _lb_gui_pid; _lb_srv_pid; } | grep -v '^$' | sort -u
}
a_shell_pids() { local s; s=$(_lb_srv_pid); if [[ -n "$s" ]]; then descendants "$s"; fi; }
a_ui_pid() { _lb_gui_pid; }

a_close() {
  local t
  for t in $(lbc ls --json 2>/dev/null | jq -r '.sessions[].tabs[1:][]?.id'); do
    lbc call tab.close "{\"tab\":\"$t\"}" >/dev/null 2>&1 || true
  done
}

a_make_cold() {
  local g; g=$(_lb_gui_pid)
  if [[ -n "$g" ]]; then kill "$g" 2>/dev/null || true; fi
  lbc kill-server >/dev/null 2>&1 || true
  for _ in $(seq 1 100); do [[ -z "$(_lb_gui_pid)$(_lb_srv_pid)" ]] && break; sleep 0.05; done
  rm -f "$LB_HOME/state.json"; rm -rf "$LB_HOME/scrollback"
}

# Cold start as a user would: the GUI starts with no server; it starts ladybirdd and opens one
# pane with the configured shell. cmd_s = time until that pane's shell exists under the server
# (pty + shell live), written to $STARTUP_STAMP by a 5 ms poller (same method as Rex).
a_startup_launch() {
  _lb_open
  (
    for _ in $(seq 1 2000); do
      s=$(_lb_srv_pid)
      if [[ -n "$s" ]] && pgrep -P "$s" -f 'zsh|bash|sh' >/dev/null 2>&1; then now >"$STARTUP_STAMP"; exit 0; fi
      sleep 0.005
    done
  ) &
}
a_startup_done() { :; }

a_teardown() {
  local g; g=$(_lb_gui_pid)
  if [[ -n "$g" ]]; then kill "$g" 2>/dev/null || true; fi
  lbc kill-server >/dev/null 2>&1 || true
}
