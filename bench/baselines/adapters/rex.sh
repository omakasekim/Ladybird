# shellcheck shell=bash
# Rex adapter. Rex is a client (Rex.app) + a per-user server ("Rex Server", which owns the
# ptys and parses VT). Both count as the product. We drive it with Rex's own CLI (`rex run`,
# `rex split`) and its AppleScript dictionary (`new session`, `show`), in sessions named lb*,
# which we kill afterwards. No sign-in, no Tailscale, no remote hosts.
REX_APP="${REX_APP:-/Applications/Rex.app}"
REX="$REX_APP/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex"
A_OWNER="Rex"
A_PID=""

a_version() { echo "Rex $(defaults read "$REX_APP/Contents/Info.plist" CFBundleShortVersionString) ($(defaults read "$REX_APP/Contents/Info.plist" CFBundleVersion))"; }

_rex_running() { pgrep -f "^$REX_APP/Contents/MacOS/Rex" >/dev/null; }
_rex_ensure() {
  if ! _rex_running; then open -a "$REX_APP"; fi
  for _ in $(seq 1 200); do "$REX" --autostart=false ls >/dev/null 2>&1 && return 0; sleep 0.05; done
  log "rex server did not come up"; return 1
}
# Show a session in the app window (creating it with one /bin/zsh -f block if needed).
_rex_show() {
  local s="$1"
  "$REX" ls 2>/dev/null | awk 'NR>1 {print $1}' | grep -qx "$s" || "$REX" new "$s" --shell=none -- /bin/zsh -f >/dev/null
  for _ in $(seq 1 50); do
    osascript -e "tell application \"Rex\" to show (first session whose name is \"$s\")" >/dev/null 2>&1 && return 0
    sleep 0.1
  done
  log "could not show rex session $s"; return 1
}

a_prepare() {
  _rex_ensure
  # Cursor blink off (Rex: Settings > Cursor > Blink; custom interval 0), so the latency probe
  # sees only key-driven pixel changes. Matches cursor-style-blink=false in the Ghostty config.
  defaults write com.superlogical.rex Workspace.terminalCursorBlinkUsesCustomInterval -bool true
  defaults write com.superlogical.rex Workspace.terminalCursorBlinkIntervalMilliseconds -int 0
}

# Product processes: the app, and everything shipped by Rex (server, its log follower and
# parent-exit watchdog) — i.e. all processes running Rex binaries, plus helper children of
# the server that are not terminal shells.
a_pids() {
  {
    pgrep -f "^$REX_APP/Contents/MacOS/Rex" || true
    pgrep -f "com.superlogical.rex/RexServer" || true
    pgrep -f "rex-parent-exit-watchdog" || true
  } | sort -u
}
a_shell_pids() {
  local s
  for s in $(pgrep -f "com.superlogical.rex/RexServer.*server run" || true); do descendants "$s"; done | sort -u |
    while read -r p; do ps -o command= -p "$p" | grep -q rex-parent-exit-watchdog || echo "$p"; done
}

# a_launch [script]: put a new terminal running script (or a shell) on screen. Non-blocking.
a_launch() {
  _rex_ensure
  _rex_show lbbench
  if [[ $# -ge 1 ]]; then
    "$REX" run -s lbbench --shell=none -- /bin/sh "$1" >/dev/null
  fi
  A_PID=$(pgrep -f "^$REX_APP/Contents/MacOS/Rex" | head -1)
}

a_run_wait() {
  _rex_ensure
  _rex_show lbbench
  "$REX" run -s lbbench --wait --shell=none -- /bin/sh "$1" >/dev/null
}

a_open_panes() {
  local n="$1" i
  _rex_ensure
  "$REX" kill lbmem >/dev/null 2>&1 || true
  _rex_show lbmem
  sleep 0.5
  for ((i = 1; i < n; i++)); do
    if ((i % 2)); then "$REX" split -s lbmem --split=right --shell=none -- /bin/zsh -f >/dev/null
    else "$REX" split -s lbmem --split=below --shell=none -- /bin/zsh -f >/dev/null; fi
    sleep 0.2
  done
  sleep 1.0
  local got; got=$("$REX" block ls -q -s lbmem 2>/dev/null | wc -l | tr -d ' ')
  [[ "$got" == "$n" ]] || log "warning: expected $n panes, rex session lbmem has $got blocks"
}

a_close() { "$REX" --autostart=false kill lbmem >/dev/null 2>&1 || true; }

# Cold: quit the app and (unless REX_KEEP_SERVER=1) stop the server, so the next launch
# starts both. REX_KEEP_SERVER=1 measures an app-only start against a running server.
a_make_cold() {
  osascript -e 'tell application "Rex" to quit' >/dev/null 2>&1 || true
  for _ in $(seq 1 100); do _rex_running || break; sleep 0.05; done
  [[ "${REX_KEEP_SERVER:-0}" == 1 ]] && return 0
  "$REX" --autostart=false server stop >/dev/null 2>&1 || true
  for _ in $(seq 1 100); do pgrep -f "com.superlogical.rex/RexServer.*server run" >/dev/null || break; sleep 0.05; done
}
# Cold start: open the app; the measurement is window-appearance (Rex restores its last
# session, so there is no command we can time from inside on a cold start).
# cmd_s for Rex = time until the restored session's shell process exists under the server
# (pty + shell live), written to $STARTUP_STAMP by a 5 ms poller.
a_startup_launch() {
  open -a "$REX_APP"
  # With the server kept running, the session's shell already exists: no cmd_s.
  [[ "${REX_KEEP_SERVER:-0}" == 1 ]] && return 0
  (
    for _ in $(seq 1 2000); do
      for s in $(pgrep -f "com.superlogical.rex/RexServer.*server run" || true); do
        if pgrep -P "$s" -f -- '-zsh|zsh|login|bash|/bin/sh -l' >/dev/null 2>&1; then now >"$STARTUP_STAMP"; exit 0; fi
      done
      sleep 0.005
    done
  ) &
}
a_startup_done() { :; }

a_teardown() {
  "$REX" --autostart=false kill lbbench lbmem >/dev/null 2>&1 || true
}
# The process that owns the window and receives key events.
a_ui_pid() { pgrep -f "^$REX_APP/Contents/MacOS/Rex" | head -1; }
