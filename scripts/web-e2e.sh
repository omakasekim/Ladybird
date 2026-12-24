#!/usr/bin/env bash
# Real-browser end-to-end tests of the web client (crates/lb-web) against a private ladybirdd.
#
#   scripts/web-e2e.sh [--skip-build]
#
# The browser always runs headless (--headless=new) and muted, with a throwaway profile, driven over
# the DevTools protocol by crates/lb-web/e2e/cdp.mjs (Node 22+, no packages). It never opens a
# window. It is found in this order: $LB_E2E_CHROME, Google Chrome, Chromium, chrome-headless-shell on
# PATH. With no browser or no Node 22+ the suite prints SKIP and exits 0. Screenshots land in
# $LB_E2E_OUT (default .scratch/webe2e/out), and everything else is deleted at the end.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT="$(cd "${SCRIPT_DIR}/.." && pwd -P)"
OUT="${LB_E2E_OUT:-$ROOT/.scratch/webe2e/out}"
BIN="${CARGO_TARGET_DIR:-$ROOT/target}/debug"

skip() { echo "SKIP web e2e: $1"; exit 0; }

chrome="${LB_E2E_CHROME:-}"
if [[ -z "$chrome" ]]; then
	for c in "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
		"/Applications/Chromium.app/Contents/MacOS/Chromium" \
		"$(command -v google-chrome 2>/dev/null || true)" \
		"$(command -v chromium 2>/dev/null || true)" \
		"$(command -v chrome-headless-shell 2>/dev/null || true)"; do
		if [[ -n "$c" && -x "$c" ]]; then chrome="$c"; break; fi
	done
fi
[[ -n "$chrome" && -x "$chrome" ]] || skip "no Chrome or Chromium found (set LB_E2E_CHROME)"
command -v node >/dev/null 2>&1 || skip "node not found"
node -e 'process.exit(typeof WebSocket === "function" ? 0 : 1)' || skip "node has no built-in WebSocket (needs Node 22+)"

if [[ "${1:-}" != "--skip-build" ]]; then
	for b in "lb_server ladybirdd" "lb_cli lb"; do
		set -- $b
		if ! (cd "$ROOT" && CARGO_INCREMENTAL=0 LADYBIRD_NO_OSASCRIPT=1 nice -n 15 cargo build -q -p "$1" --bin "$2"); then
			[[ -x "$BIN/$2" ]] || { echo "web e2e: $2 does not build" >&2; exit 1; }
			echo "web e2e: WARNING: $2 does not build; using the existing $BIN/$2" >&2
		fi
	done
fi
for b in ladybirdd lb; do [[ -x "$BIN/$b" ]] || { echo "web e2e: $BIN/$b missing (run without --skip-build)" >&2; exit 1; }; done

mkdir -p "$OUT"
rm -f "$OUT"/*.png
export LADYBIRD_NO_OSASCRIPT=1
exec node "$ROOT/crates/lb-web/e2e/e2e.mjs" "$chrome" "$BIN" "$OUT"
