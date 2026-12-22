#!/usr/bin/env bash
# run_all.sh ADAPTER [ADAPTER...]  -- every measurement, in a fixed order, for each product.
# Results land in bench/baselines/results/<test>-<adapter>.tsv (each file starts with a
# context line: date, machine, macOS, load average, product version).
# Waits for the 1-minute load average to drop below MAX_LOAD (default 3.0, up to 10 min).
set -euo pipefail
cd "$(dirname "$0")"
MAX_LOAD="${MAX_LOAD:-3.0}"
wait_quiet() {
  for _ in $(seq 1 60); do
    l=$(sysctl -n vm.loadavg | awk '{print $2}')
    awk -v l="$l" -v m="$MAX_LOAD" 'BEGIN{exit !(l<m)}' && return 0
    echo "load $l >= $MAX_LOAD, waiting" >&2; sleep 10
  done
  echo "load still high; running anyway (recorded in results)" >&2
}
for a in "$@"; do
  if [[ "$a" == pi ]]; then wait_quiet; ./pi.sh; continue; fi
  wait_quiet; ./startup.sh "$a" 10
  if [[ "$a" == rex ]]; then wait_quiet; REX_KEEP_SERVER=1 ./startup.sh rex 10; fi
  wait_quiet; ./throughput.sh "$a" 5
  wait_quiet; ./memory_idle.sh "$a" "1 10" 30
  wait_quiet; ./latency.sh "$a" 60
done
