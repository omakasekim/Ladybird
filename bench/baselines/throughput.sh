#!/usr/bin/env bash
# throughput.sh ADAPTER [RUNS=5]
# Wall time of output-heavy commands run INSIDE the terminal, timed from inside the command
# (perl Time::HiRes before/after), so terminal startup is excluded. The window is on screen
# and visible during the run. Tests:
#   cat100m : cat of the 100 MiB mixed corpus (gen_mixed.py, seed 1337: ASCII + SGR + CJK)
#   yes500m : yes | head -c 500000000 | cat   (the trailing cat matters on macOS: BSD head
#             writes through line-buffered stdio when stdout is a tty, i.e. one write(2) per
#             2-byte line, which makes head itself the bottleneck; cat writes in pipe-sized
#             blocks like GNU head does)
# Reports median and min per test. The pty must be fully drained for `cat` to return, so this
# measures how fast the terminal consumes (parses) output; frame rendering is decoupled in
# all modern terminals and not separately measured here.
source "$(dirname "$0")/lib.sh"
load_adapter "${1:?adapter}"; RUNS="${2:-5}"
helpers; a_prepare
CORPUS="$WORK/mixed-100M.txt"
[[ -f "$CORPUS" ]] || python3 -I "$BASE_DIR/gen_mixed.py" "$CORPUS" >&2
OUT="$RESULTS/throughput-$ADAPTER.tsv"
context_line >"$OUT"; echo -e "test\trun\tseconds\tMB_per_s\tload1" >>"$OUT"
TS="$WORK/tp.times"
mk() { # name, command
  cat >"$WORK/tp-$1.sh" <<S
#!/bin/sh
t0=\$(perl -MTime::HiRes=time -e 'printf "%.6f", time')
$2
t1=\$(perl -MTime::HiRes=time -e 'printf "%.6f", time')
printf '\033[0m'
echo "\$t0 \$t1" > "$TS"
S
  chmod +x "$WORK/tp-$1.sh"
}
mk cat100m "cat '$CORPUS'"
mk yes500m "yes | head -c 500000000 | cat"
for t in cat100m yes500m; do
  bytes=$([[ $t == cat100m ]] && stat -f %z "$CORPUS" || echo 500000000)
  for ((i = 1; i <= RUNS; i++)); do
    rm -f "$TS"; sleep 1
    a_run_wait "$WORK/tp-$t.sh"
    for _ in $(seq 1 100); do [[ -s "$TS" ]] && break; sleep 0.05; done
    s=$(awk '{printf "%.4f", $2-$1}' "$TS" 2>/dev/null || echo NA)
    mbs=$(awk -v s="$s" -v b="$bytes" 'BEGIN{ if (s=="NA") print "NA"; else printf "%.1f", b/1e6/s }')
    echo -e "$t\t$i\t$s\t$mbs\t$(loadavg | cut -d' ' -f1)" | tee -a "$OUT" >&2
  done
  echo "$t seconds: $(awk -F'\t' -v t=$t 'NR>2 && $1==t && $3!="NA" {print $3}' "$OUT" | stats)  (median min max n)" | tee -a "$OUT"
done
a_teardown
