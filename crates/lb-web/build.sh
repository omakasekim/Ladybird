#!/bin/sh
# Build the web client into dist/ (gzipped, embedded by ladybirdd's `web` feature).
# Needs: the wasm32-unknown-unknown target (rustup target add wasm32-unknown-unknown) and
# wasm-bindgen-cli matching Cargo.toml's wasm-bindgen version (cargo install wasm-bindgen-cli
# --version 0.2.129). wasm-opt (binaryen) is used when present.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/target/web-wasm}
OUT=$TARGET_DIR/lb-web-out
CARGO="cargo"
if command -v rustup >/dev/null 2>&1 && rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown; then
  CARGO="rustup run stable cargo"
fi
# Keep build-machine paths (home directory, checkout) out of the shipped wasm's panic strings.
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$ROOT=. --remap-path-prefix=$HOME=~"
export RUSTFLAGS
CARGO_TARGET_DIR=$TARGET_DIR nice -n 15 $CARGO build -p lb_web --lib --release --target wasm32-unknown-unknown
rm -rf "$OUT" && mkdir -p "$OUT"
wasm-bindgen --target web --no-typescript --out-dir "$OUT" "$TARGET_DIR/wasm32-unknown-unknown/release/lb_web.wasm"
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -Oz --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext \
    -o "$OUT/lb_web_bg.opt.wasm" "$OUT/lb_web_bg.wasm" && mv "$OUT/lb_web_bg.opt.wasm" "$OUT/lb_web_bg.wasm"
fi
cp "$HERE"/web/index.html "$HERE"/web/app.js "$HERE"/web/app.css "$HERE"/web/icon.svg "$HERE"/web/manifest.json "$OUT"/
rm -f "$HERE"/dist/*.gz
total=0
for f in index.html app.js app.css icon.svg manifest.json lb_web.js lb_web_bg.wasm; do
  gzip -9 -n -c "$OUT/$f" > "$HERE/dist/$f.gz"
  raw=$(wc -c < "$OUT/$f" | tr -d ' ')
  gz=$(wc -c < "$HERE/dist/$f.gz" | tr -d ' ')
  total=$((total + gz))
  printf '%-16s %8s bytes  %7s gzipped\n' "$f" "$raw" "$gz"
done
printf '%-16s %8s        %7s gzipped (budget 1572864)\n' total "" "$total"
[ "$total" -lt 1572864 ] || { echo "over the 1.5 MB budget" >&2; exit 1; }
