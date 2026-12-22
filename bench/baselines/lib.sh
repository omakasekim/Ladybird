# shellcheck shell=bash
# Shared helpers for bench/baselines/*.sh. Source it; then `load_adapter <name>`.
set -euo pipefail

BASE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
LADYBIRD_ROOT="$(cd "$BASE_DIR/../.." && pwd)"
# Work dir for generated data, configs and compiled helpers (gitignored).
WORK="${LB_BENCH_WORK:-$LADYBIRD_ROOT/.scratch/bench-baselines}"
RESULTS="${LB_BENCH_RESULTS:-$BASE_DIR/results}"
mkdir -p "$WORK" "$RESULTS"

now() { perl -MTime::HiRes=time -e 'printf "%.6f\n", time'; }
log() { printf '[%s] %s\n' "$(date +%H:%M:%S)" "$*" >&2; }
loadavg() { sysctl -n vm.loadavg | tr -d '{}' | awk '{print $1" "$2" "$3}'; }

# Compile the Swift helpers once (into $WORK/bin).
helpers() {
  mkdir -p "$WORK/bin"
  local h
  for h in winwait keypost latency; do
    if [[ ! -x "$WORK/bin/$h" || "$BASE_DIR/helpers/$h.swift" -nt "$WORK/bin/$h" ]]; then
      swiftc -O -o "$WORK/bin/$h" "$BASE_DIR/helpers/$h.swift" >&2
    fi
  done
  WINWAIT="$WORK/bin/winwait"; KEYPOST="$WORK/bin/keypost"; LATENCY="$WORK/bin/latency"
}

# stats: reads numbers on stdin, prints "median min max n".
stats() {
  sort -g | awk '{a[NR]=$1} END {if (NR==0) {print "NA NA NA 0"; exit}
    m = (NR%2) ? a[(NR+1)/2] : (a[NR/2]+a[NR/2+1])/2; printf "%.4f %.4f %.4f %d\n", m, a[1], a[NR], NR}'
}

# Sum RSS (KiB) of a list of pids.
rss_kib() { [[ $# -eq 0 ]] && { echo 0; return; }; ps -o rss= -p "$(IFS=,; echo "$*")" 2>/dev/null | awk '{s+=$1} END {print s+0}'; }
# Sum phys_footprint (KiB) of pids, as Activity Monitor's "Memory" column reports.
footprint_kib() {
  [[ $# -eq 0 ]] && { echo 0; return; }
  local p tot=0 v
  for p in "$@"; do
    v=$(footprint -p "$p" 2>/dev/null | awk '/phys_footprint:/ {n=$2; u=$3; if (u=="GB") n*=1048576; else if (u=="MB") n*=1024; else if (u=="B") n/=1024; print int(n); exit}')
    tot=$((tot + ${v:-0}))
  done
  echo "$tot"
}
# Cumulative CPU seconds (user+sys) of pids, from ps TIME ([[dd-]hh:]mm:ss.cc).
cpu_secs() {
  [[ $# -eq 0 ]] && { echo 0; return; }
  ps -o time= -p "$(IFS=,; echo "$*")" 2>/dev/null | awk '{n=split($1,p,":"); s=0; for(i=1;i<=n;i++){ s=s*60+p[i] } t+=s} END {printf "%.2f\n", t+0}'
}
# All descendants of a pid (not including itself).
descendants() {
  local kids k
  kids=$(pgrep -P "$1" || true)
  for k in $kids; do echo "$k"; descendants "$k"; done
}

# load_adapter NAME|PATH: NAME loads adapters/NAME.sh; a value containing '/' or ending in
# .sh is sourced as given (e.g. bench/adapters/ladybird.sh), ADAPTER = its basename.
# Adapter contract (see adapters/ghostty.sh, adapters/rex.sh):
#   A_OWNER              CGWindow owner name of the GUI (startup.sh's window poller)
#   a_version            print "<Product> <version>"
#   a_prepare            temp config (never the user's), cursor blink OFF, pane shell /bin/zsh -f
#   a_launch [script]    new on-screen terminal running script (or the shell); non-blocking
#   a_run_wait script    run script in a visible terminal; return after it exits
#   a_open_panes N       one window with N panes, each running /bin/zsh -f
#   a_pids               ALL product processes (GUI + daemon/server + helpers), not pane shells
#   a_shell_pids         the pane shells (reported separately)
#   a_ui_pid             the process that owns the window and receives key events
#   a_close              close what a_open_panes/a_launch opened
#   a_make_cold          ensure no product process runs (daemon too)
#   a_startup_launch S   launch as a user would (`open`), running S if supported; or write
#                        $STARTUP_STAMP (epoch secs) when the first pane's shell is live
#   a_startup_done       wait for/clean up after one startup run
#   a_teardown           final cleanup (only what we started)
load_adapter() {
  local name="$1" f
  if [[ "$name" == */* || "$name" == *.sh ]]; then
    f="$name"; name="$(basename "$name" .sh)"
  else
    f="$BASE_DIR/adapters/$name.sh"
  fi
  [[ -f "$f" ]] || { echo "no adapter $f (have: $(ls "$BASE_DIR/adapters" | sed 's/\.sh//' | tr '\n' ' '))" >&2; exit 2; }
  # shellcheck source=/dev/null
  source "$f"
  ADAPTER="$name"
}

# Record machine/run context as a one-line JSON-ish header for result files.
context_line() {
  printf 'date=%s host_model=%s cpu="%s" macos=%s load="%s" adapter=%s version="%s"\n' \
    "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$(sysctl -n hw.model)" "$(sysctl -n machdep.cpu.brand_string)" \
    "$(sw_vers -productVersion)" "$(loadavg)" "${ADAPTER:-?}" "$(a_version 2>/dev/null || echo '?')"
}
