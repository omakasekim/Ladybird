#!/usr/bin/env bash
# bench/server.sh [RUNS=5]
# Ladybird-only measurements that need no GUI:
#   lb_roundtrip : wall time of `lb ls` against a running local server (process start, connect,
#                  state.get, print), N=200, median/min.
#   lb_version   : wall time of `lb version` with no server (pure process start), N=200.
#   srv_cat100m  : ladybirdd parse throughput with no client attached: `lb run --wait -- cat FILE`
#                  timed from inside the pane (perl Time::HiRes), so spawn cost is excluded.
#   srv_yes500m  : same for `yes | head -c 500000000 | cat`.
#   idle         : ladybirdd CPU seconds over 30 s with 10 idle zsh panes, and RSS / phys_footprint.
# Uses a temp LADYBIRD_HOME; kills the server it started. Results: bench/results/server.tsv.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RUNS="${1:-5}"
LB="${LB:-$ROOT/target/release/lb}"
OUT_DIR="$ROOT/bench/results"
WORK="$ROOT/.scratch/bench-ladybird"
mkdir -p "$OUT_DIR" "$WORK"
[[ -x "$LB" ]] || { echo "build first: cargo build --release -p lb_cli -p lb_server" >&2; exit 1; }

LADYBIRD_HOME="$(mktemp -d /tmp/lbbench.XXXXXX)"
export LADYBIRD_HOME
cleanup() {
  local pid
  pid=$(jq -r '.pid // empty' "$LADYBIRD_HOME/server.json" 2>/dev/null || true)
  [[ -n "$pid" ]] && kill "$pid" 2>/dev/null || true
  rm -rf "$LADYBIRD_HOME"
}
trap cleanup EXIT

stats() { sort -g | awk '{a[NR]=$1} END {if (NR==0) {print "NA NA NA 0"; exit}
  m = (NR%2) ? a[(NR+1)/2] : (a[NR/2]+a[NR/2+1])/2; printf "%.4f %.4f %.4f %d\n", m, a[1], a[NR], NR}'; }

# Wall time of N runs of a command, one perl process for all (no fork noise from the timer).
time_n() { # n cmd...
  perl -MTime::HiRes=time -e '
    my $n = shift; open(my $out, ">&", \*STDOUT) or die; open(STDOUT, ">", "/dev/null") or die;
    for (1..$n) { my $t = time; system(@ARGV) == 0 or die "failed: @ARGV\n"; printf $out "%.6f\n", time - $t }
  ' "$@"
}

TSV="$OUT_DIR/server.tsv"
{
  echo -e "# $(date -u +%FT%TZ) $(sysctl -n machdep.cpu.brand_string) $(sw_vers -productVersion) lb=$("$LB" version | head -1)"
  echo -e "test\tmedian\tmin\tmax\tn\tunit"
} >"$TSV"

r=$(time_n 200 "$LB" version | stats | awk '{printf "%.3f\t%.3f\t%.3f\t%d", $1*1000, $2*1000, $3*1000, $4}')
echo -e "lb_version\t$r\tms" | tee -a "$TSV"

"$LB" server start --no-restore >/dev/null
"$LB" new bench >/dev/null
time_n 5 "$LB" ls >/dev/null
r=$(time_n 200 "$LB" ls | stats | awk '{printf "%.3f\t%.3f\t%.3f\t%d", $1*1000, $2*1000, $3*1000, $4}')
echo -e "lb_roundtrip\t$r\tms" | tee -a "$TSV"

CORPUS="$ROOT/.scratch/bench-baselines/mixed-100M.txt"
if [[ ! -f "$CORPUS" ]]; then
  if [[ -f "$ROOT/bench/baselines/gen_mixed.py" ]]; then
    mkdir -p "$(dirname "$CORPUS")"; python3 -I "$ROOT/bench/baselines/gen_mixed.py" "$CORPUS" >&2
  else
    echo "no corpus generator; skipping srv_cat100m" >&2; CORPUS=""
  fi
fi

TS="$WORK/srv.times"
mk() { # name command
  cat >"$WORK/srv-$1.sh" <<S
#!/bin/sh
t0=\$(perl -MTime::HiRes=time -e 'printf "%.6f", time')
$2
t1=\$(perl -MTime::HiRes=time -e 'printf "%.6f", time')
echo "\$t0 \$t1" > "$TS"
S
  chmod +x "$WORK/srv-$1.sh"
}
[[ -n "$CORPUS" ]] && mk cat100m "cat '$CORPUS'"
mk yes500m "yes | head -c 500000000 | cat"
for t in cat100m yes500m; do
  [[ -x "$WORK/srv-$t.sh" ]] || continue
  bytes=$([[ $t == cat100m ]] && stat -f %z "$CORPUS" || echo 500000000)
  vals=""
  for ((i = 1; i <= RUNS; i++)); do
    rm -f "$TS"
    "$LB" run --wait --label "srv-$t-$i" -- "$WORK/srv-$t.sh" >/dev/null 2>&1 || true
    for _ in $(seq 1 100); do [[ -s "$TS" ]] && break; sleep 0.05; done
    s=$(awk '{printf "%.4f", $2-$1}' "$TS")
    vals+="$s"$'\n'
    "$LB" close "srv-$t-$i" >/dev/null 2>&1 || true
  done
  r=$(printf '%s' "$vals" | stats)
  med=$(awk '{print $1}' <<<"$r")
  echo -e "srv_$t\t$(awk '{printf "%.3f\t%.3f\t%.3f\t%d", $1, $2, $3, $4}' <<<"$r")\ts ($(awk -v b="$bytes" -v s="$med" 'BEGIN{printf "%.0f", b/1048576/s}') MiB/s median)" | tee -a "$TSV"
done

# Idle: 10 panes of zsh -f, settle, then CPU over 30 s.
for i in $(seq 1 10); do "$LB" run --label "idle$i" -- /bin/zsh -f >/dev/null; done
sleep 5
SPID=$(jq -r .pid "$LADYBIRD_HOME/server.json")
cpu() { ps -o time= -p "$1" | awk '{n=split($1,p,":"); s=0; for(i=1;i<=n;i++){ s=s*60+p[i] } printf "%.2f\n", s}'; }
c0=$(cpu "$SPID"); sleep 30; c1=$(cpu "$SPID")
rss=$(ps -o rss= -p "$SPID" | tr -d ' ')
fp=$(footprint -p "$SPID" 2>/dev/null | awk '/phys_footprint:/ {print $2" "$3; exit}')
echo -e "idle10_cpu\t$(awk -v a="$c0" -v b="$c1" 'BEGIN{printf "%.2f", (b-a)/30*100}')\t\t\t1\t% CPU over 30 s, 10 idle panes" | tee -a "$TSV"
echo -e "idle10_rss\t$(awk -v k="$rss" 'BEGIN{printf "%.1f", k/1024}')\t\t\t1\tMiB RSS (phys_footprint ${fp:-NA})" | tee -a "$TSV"
"$LB" kill-server >/dev/null
