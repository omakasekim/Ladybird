# shellcheck shell=bash
# Ghostty adapter. Each measurement launches a SEPARATE Ghostty process (`open -n`) with a
# clean temp config (--config-default-files=false), so the user's own Ghostty windows and
# config are never touched. Only the pid we started is ever signalled.
GHOSTTY_APP="${GHOSTTY_APP:-/Applications/Ghostty.app}"
GHOSTTY_BIN="$GHOSTTY_APP/Contents/MacOS/ghostty"
A_OWNER="Ghostty"   # CGWindow owner name
A_PID=""

a_version() { "$GHOSTTY_BIN" --version 2>/dev/null | awk '/- version:/ {print "Ghostty " $3; exit}'; }

a_prepare() {
  GHOSTTY_CONF="$WORK/ghostty-bench.conf"
  cat >"$GHOSTTY_CONF" <<CONF
quit-after-last-window-closed = true
wait-after-command = false
confirm-close-surface = false
window-save-state = never
auto-update = off
command = /bin/zsh -f
cursor-style-blink = false
CONF
}

_ghostty_new_pid() { # $1 = comma list of pids that existed before
  local p
  for _ in $(seq 1 3000); do
    for p in $(pgrep -x ghostty || true); do
      [[ ",$1," == *",$p,"* ]] || { echo "$p"; return 0; }
    done
    sleep 0.005
  done
  return 1
}

# a_launch [script]: start a new instance (optionally running script instead of a shell).
# Non-blocking; sets A_PID.
a_launch() {
  local before; before=$(pgrep -x ghostty | tr '\n' , || true)
  if [[ $# -ge 1 ]]; then
    open -na "$GHOSTTY_APP" --args --config-default-files=false --config-file="$GHOSTTY_CONF" -e "$1"
  else
    open -na "$GHOSTTY_APP" --args --config-default-files=false --config-file="$GHOSTTY_CONF"
  fi
  A_PID=$(_ghostty_new_pid "$before")
}

# a_run_wait script: run script in a new window, return when it has exited.
a_run_wait() {
  a_launch "$1"
  while kill -0 "$A_PID" 2>/dev/null; do sleep 0.05; done
}

# a_open_panes N: one window with N panes (splits), each running /bin/zsh -f.
a_open_panes() {
  local n="$1" i
  a_launch
  sleep 1.0
  for ((i = 1; i < n; i++)); do
    if ((i % 2)); then "$KEYPOST" "$A_PID" 2 cmd; else "$KEYPOST" "$A_PID" 2 cmd,shift; fi  # Cmd+D / Cmd+Shift+D
    sleep 0.4
  done
  sleep 1.0
  local got; got=$(pgrep -P "$A_PID" | wc -l | tr -d ' ')
  [[ "$got" == "$n" ]] || log "warning: expected $n panes, ghostty has $got pty children"
}

# Product processes (the terminal itself, not the shells inside it).
a_pids() { echo "$A_PID"; }
a_shell_pids() { descendants "$A_PID"; }

a_close() { [[ -n "$A_PID" ]] && kill "$A_PID" 2>/dev/null; while kill -0 "$A_PID" 2>/dev/null; do sleep 0.05; done; A_PID=""; }
# Make sure the next launch is "cold" (process not running). Nothing persistent for Ghostty.
a_make_cold() { :; }
a_teardown() { a_close || true; }

# Startup: launch a new instance whose command writes a timestamp as its first action.
a_startup_launch() { a_launch "$1"; }
a_startup_done() { while kill -0 "$A_PID" 2>/dev/null; do sleep 0.05; done; }
# The process that owns the window and receives key events.
a_ui_pid() { echo "$A_PID"; }
