#!/usr/bin/env bash
# latency.sh ADAPTER [SAMPLES=60]
# Keystroke-to-composited-frame latency (helpers/latency.swift):
#   open one pane running /bin/zsh -f; wait until the window's pixels are stable for 300 ms;
#   post a key ('x', then Backspace, alternating) to the product's PID with CGEvent.postToPid;
#   capture the window with ScreenCaptureKit (SCStream at the display rate) and take the
#   displayTime (mach time) of the first frame whose pixels differ; latency = that - send time.
# Resolution is one display refresh (16.7 ms at 60 Hz); the number includes the terminal's
# input handling, pty echo by the shell, render, and WindowServer composition; it excludes
# keyboard hardware/USB and panel scan-out. Cursor blink is disabled where configurable.
# Needs Screen Recording + Accessibility permission for the calling process.
source "$(dirname "$0")/lib.sh"
load_adapter "${1:?adapter}"; N="${2:-60}"
helpers; a_prepare
OUT="$RESULTS/latency-$ADAPTER.txt"
context_line >"$OUT"
a_open_panes 1
sleep 2
APID=$(a_ui_pid)
WIN=$("$WINWAIT" list | awk -F'\t' -v p="$APID" '$1==p && $3==0 {print $5; exit}')
log "pid=$APID window=$WIN"
# Bring the product to the front (a real user types into the active app; some apps ignore
# key events while inactive). Keys still go only to this PID.
osascript -e "tell application \"System Events\" to set frontmost of (first process whose unix id is $APID) to true" >/dev/null
sleep 1
"$LATENCY" "$APID" "$WIN" "$N" 2>"$WORK/latency.err" | tee -a "$OUT"
grep -E '^(config|stream_frames)' "$WORK/latency.err" | tee -a "$OUT"
grep -E '^sample' "$WORK/latency.err" >>"$OUT"
a_close
a_teardown
