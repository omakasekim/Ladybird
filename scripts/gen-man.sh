#!/usr/bin/env bash
# Generate the man pages and shell completion scripts from `lb` itself.
#   scripts/gen-man.sh [OUT_DIR] [path-to-lb]
# OUT_DIR (default <repo>/target/man) gets:
#   man/man1/lb.1, man/man1/lb-<command>.1 ..., man/man1/ladybirdd.1, man/man1/ladybird.1
#   completions/_lb (zsh), completions/lb.bash, completions/lb.fish, completions/_lb.ps1
# The pages and scripts are platform independent, so a host `lb` can make them for any target.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
OUT="${1:-$ROOT/target/man}"
L="${2:-}"
if [[ -z "$L" ]]; then
  for c in "$ROOT/target/release/lb" "$ROOT/target/debug/lb"; do
    # Skip a stale build that predates `lb __man`.
    if [[ -x "$c" ]] && "$c" __man --help >/dev/null 2>&1; then L="$c"; break; fi
  done
fi
if [[ -z "$L" ]]; then
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}" nice -n 15 cargo build --manifest-path "$ROOT/Cargo.toml" -q -p lb_cli --bin lb
  L="$ROOT/target/debug/lb"
fi
rm -rf "$OUT/man/man1" "$OUT/completions"
mkdir -p "$OUT/man/man1" "$OUT/completions"
LADYBIRD_NO_AUTOSTART=1 "$L" __man "$OUT/man/man1" >/dev/null
"$L" completions zsh >"$OUT/completions/_lb"
"$L" completions bash >"$OUT/completions/lb.bash"
"$L" completions fish >"$OUT/completions/lb.fish"
"$L" completions powershell >"$OUT/completions/_lb.ps1"
echo "wrote $(ls "$OUT/man/man1" | wc -l | tr -d ' ') man pages and 4 completion scripts to $OUT"
