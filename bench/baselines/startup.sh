#!/usr/bin/env bash
# startup.sh ADAPTER [RUNS=10]
# Launch-to-first-window. For each run: make the product cold (process not running; disk
# cache stays warm), start the window poller (helpers/winwait: polls CGWindowListCopyWindowInfo
# every 1 ms for a NEW on-screen layer-0 window >= 100x100 owned by the product), take t0,
# then launch exactly as a user would (`open`). Reports:
#   window_s : t0 -> window listed on screen by the WindowServer
#   cmd_s    : t0 -> first instruction of the command running inside the terminal (when the
#              adapter can launch with a command; proves a pty+shell is live)
source "$(dirname "$0")/lib.sh"
load_adapter "${1:?adapter}"; RUNS="${2:-10}"
helpers; a_prepare
OUT="$RESULTS/startup-$ADAPTER${REX_KEEP_SERVER:+-keepserver}.tsv"
context_line >"$OUT"; echo -e "run\twindow_s\tcmd_s\tload1" >>"$OUT"
STAMP="$WORK/startup.stamp"; export STARTUP_STAMP="$STAMP"
cat >"$WORK/startup-cmd.sh" <<S
#!/bin/sh
perl -MTime::HiRes=time -e 'printf "%.6f\\n", time' > "$STAMP"
sleep 1.5
S
chmod +x "$WORK/startup-cmd.sh"
for ((i = 1; i <= RUNS; i++)); do
  a_make_cold; sleep 2
  rm -f "$STAMP"
  "$WINWAIT" wait "$A_OWNER" 20 >"$WORK/winwait.out" & ww=$!
  sleep 0.3                       # let winwait snapshot pre-existing windows
  t0=$(now)
  a_startup_launch "$WORK/startup-cmd.sh"
  wait "$ww" || true
  tw=$(cut -f1 "$WORK/winwait.out")
  for _ in $(seq 1 100); do [[ -s "$STAMP" ]] && break; sleep 0.02; done
  tc=$(cat "$STAMP" 2>/dev/null || echo)
  w=$(awk -v a="$t0" -v b="$tw" 'BEGIN{ if (b=="" || b=="timeout") print "NA"; else printf "%.4f", b-a }')
  c=$(awk -v a="$t0" -v b="$tc" 'BEGIN{ if (b=="") print "NA"; else printf "%.4f", b-a }')
  echo -e "$i\t$w\t$c\t$(loadavg | cut -d' ' -f1)" | tee -a "$OUT" >&2
  a_startup_done
done
echo "window_s: $(awk -F'\t' 'NR>2 && $1 ~ /^[0-9]+$/ && $2!="NA" {print $2}' "$OUT" | stats)  (median min max n)" | tee -a "$OUT"
echo "cmd_s:    $(awk -F'\t' 'NR>2 && $1 ~ /^[0-9]+$/ && $3!="NA" {print $3}' "$OUT" | stats)" | tee -a "$OUT"
a_teardown
