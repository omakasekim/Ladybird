#!/usr/bin/env bash
# memory_idle.sh ADAPTER [PANES="1 10"] [IDLE_SECS=30]
# For each pane count: open one window with N panes (each an idle /bin/zsh -f), settle 5 s,
# then record
#   rss_mib        : sum of ps RSS over ALL the product's processes (e.g. Rex.app + Rex Server
#                    + its helpers), excluding the shells running inside the panes
#   footprint_mib  : sum of phys_footprint (what Activity Monitor shows) over the same pids
#   shells_rss_mib : RSS of the pane shells/login processes (reported separately, not product)
#   idle_cpu_pct   : (CPU seconds consumed by the product pids over IDLE_SECS) / IDLE_SECS * 100,
#                    from ps cumulative TIME (10 ms resolution), window visible, no input
# The window is left unfocused-but-visible; nothing is typed.
source "$(dirname "$0")/lib.sh"
load_adapter "${1:?adapter}"; PANES="${2:-1 10}"; IDLE="${3:-30}"
helpers; a_prepare
OUT="$RESULTS/memory-$ADAPTER.tsv"
context_line >"$OUT"
echo -e "panes\tproduct_pids\trss_mib\tfootprint_mib\tshells_rss_mib\tidle_cpu_pct\tidle_secs\tload1" >>"$OUT"
for n in $PANES; do
  a_open_panes "$n"
  sleep 5
  P=($(a_pids))
  SH=($(a_shell_pids))
  rss=$(rss_kib ${P[*]:-}); fp=$(footprint_kib ${P[*]:-}); srss=$(rss_kib ${SH[*]:-})
  c0=$(cpu_secs ${P[*]:-}); t0=$(now)
  sleep "$IDLE"
  c1=$(cpu_secs ${P[*]:-}); t1=$(now)
  cpu=$(awk -v a="$c0" -v b="$c1" -v s="$t0" -v e="$t1" 'BEGIN{printf "%.2f", (b-a)/(e-s)*100}')
  row=$(printf '%s\t%s\t%.1f\t%.1f\t%.1f\t%s\t%.1f\t%s' "$n" "$(IFS=,; echo "${P[*]}")" \
    "$(echo "$rss/1024" | bc -l)" "$(echo "$fp/1024" | bc -l)" "$(echo "$srss/1024" | bc -l)" "$cpu" \
    "$(echo "$t1-$t0" | bc -l)" "$(loadavg | cut -d' ' -f1)")
  echo "$row" | tee -a "$OUT"
  a_close; sleep 2
done
a_teardown
