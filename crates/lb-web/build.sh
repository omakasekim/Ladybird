#!/bin/sh
# Build the web client into dist/ (gzipped, embedded by ladybirdd's `web` feature).
# Needs: the wasm32-unknown-unknown target (rustup target add wasm32-unknown-unknown) and
# wasm-bindgen-cli matching Cargo.toml's wasm-bindgen version (cargo install wasm-bindgen-cli
# --version 0.2.129). wasm-opt (binaryen) is used when present.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
# The workspace target dir (wasm artifacts live under its wasm32-unknown-unknown/).
TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/target}
OUT=$TARGET_DIR/lb-web-out
CARGO_INCREMENTAL=0 && export CARGO_INCREMENTAL
CARGO="cargo"
if command -v rustup >/dev/null 2>&1 && rustup target list --installed 2>/dev/null | grep -q wasm32-unknown-unknown; then
  CARGO="rustup run stable cargo"
  # A Homebrew rustc earlier in PATH has no wasm32 std: name the toolchain's own.
  RUSTC=$(rustup which --toolchain stable rustc) && export RUSTC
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
cp "$HERE"/web/index.html "$HERE"/web/app.js "$HERE"/web/app.css "$HERE"/web/icon.svg "$HERE"/web/manifest.json \
  "$HERE"/web/sw.js "$HERE"/web/icon-192.png "$HERE"/web/icon-512.png "$OUT"/
rm -f "$HERE"/dist/*.gz
total=0
for f in index.html app.js app.css icon.svg manifest.json sw.js icon-192.png icon-512.png lb_web.js lb_web_bg.wasm; do
  gzip -9 -n -c "$OUT/$f" > "$HERE/dist/$f.gz"
  raw=$(wc -c < "$OUT/$f" | tr -d ' ')
  gz=$(wc -c < "$HERE/dist/$f.gz" | tr -d ' ')
  total=$((total + gz))
  printf '%-16s %8s bytes  %7s gzipped\n' "$f" "$raw" "$gz"
done
# Budget: 250 KB gzipped for everything a browser downloads (docs/web.md "Size").
printf '%-16s %8s        %7s gzipped (budget 256000)\n' total "" "$total"
[ "$total" -lt 256000 ] || { echo "over the 250 KB budget" >&2; exit 1; }
