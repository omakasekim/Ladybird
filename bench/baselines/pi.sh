#!/usr/bin/env bash
# pi.sh [RUNS=10] [IDLE_SECS=30]  -- also usable for any TUI: PI_CMD="lb ..." PI_MARKER=regex
# Pi (pi.dev) is a coding-agent TUI that runs inside a terminal, not a terminal emulator, so
# only TUI-level numbers are comparable. Everything runs offline (--offline), with a temporary
# --agent-dir and --session-dir (no credentials, no model configured, no tokens spent):
#   cold start: spawn on a 120x40 pty (helpers/pty_tui.py) -> first byte, -> first full prompt
#               render (marker: the input box, two horizontal rules), -> settled (1 s quiet)
#   RSS of the whole process tree and idle CPU over IDLE_SECS with the prompt idle.
# Variants: default (discovers skills/extensions/context files like a user run would) and
# minimal (--no-skills --no-extensions --no-context-files --no-mcp).
source "$(dirname "$0")/lib.sh"
RUNS="${1:-10}"; IDLE="${2:-30}"
PI="${PI_BIN:-$HOME/.local/bin/pi}"
H="$WORK/pihome"; rm -rf "$H"; mkdir -p "$H/agent" "$H/sessions" "$H/cwd"
DEFAULT_MARKER='─{20}[\s\S]*─{20}'
MARKER="${PI_MARKER:-$DEFAULT_MARKER}"
OUT="$RESULTS/pi.tsv"
ADAPTER=pi
a_version() { echo "pi $("$PI" --version 2>&1 | tail -1)"; }
context_line >"$OUT"
echo -e "variant\trun\tfirst_byte_s\tprompt_s\tsettled_s\trss_mib\tidle_cpu_pct\tidle_secs\tprocs\tload1" >>"$OUT"
run() { # variant, idle, args...
  local v="$1" idle="$2"; shift 2
  (cd "$H/cwd" && python3 -I "$BASE_DIR/helpers/pty_tui.py" --marker "$MARKER" --idle "$idle" -- "$PI" \
     --agent-dir "$H/agent" --session-dir "$H/sessions" --offline "$@")
}
for variant in default minimal; do
  extra=(); [[ $variant == minimal ]] && extra=(--no-skills --no-extensions --no-context-files --no-mcp)
  run "$variant" 1 "${extra[@]+"${extra[@]}"}" >/dev/null   # warm the disk cache once
  for ((i = 1; i <= RUNS; i++)); do
    idle=1; [[ $i == 1 ]] && idle="$IDLE"            # one long idle sample per variant
    r=$(run "$variant" "$idle" "${extra[@]+"${extra[@]}"}")
    g() { echo "$r" | tr '\t' '\n' | awk -F= -v k="$1" '$1==k {print $2}'; }
    echo -e "$variant\t$i\t$(g first_byte_s)\t$(g marker_s)\t$(g settled_s)\t$(g rss_mib)\t$(g idle_cpu_pct)\t$(g idle_secs)\t$(g procs)\t$(loadavg | cut -d' ' -f1)" | tee -a "$OUT" >&2
  done
  for col in 3 4 5 6; do
    name=$(sed -n 2p "$OUT" | cut -f$col)
    echo "$variant $name: $(awk -F'\t' -v v=$variant -v c=$col 'NR>2 && $1==v && $c!="None" && $c!="" {print $c}' "$OUT" | stats)  (median min max n)" | tee -a "$OUT"
  done
done
rm -rf "$H"
