#!/usr/bin/env bash
# Headless Linux smoke test: ladybirdd + lb inside a throwaway container (no GUI, no display).
#
#   packaging/linux/smoke-container.sh [--image IMAGE] [--target TRIPLE] [--skip-build]
#
# Needs a running Docker daemon (it never starts Docker Desktop). Defaults: the host's arch
# (aarch64 on Apple silicon, x86_64 elsewhere) and python:3.12-slim (any glibc >= 2.28 image
# with bash works). Binaries come from target/xc/<triple>/release (cross build) or
# target/<triple>/release; pass --skip-build to reuse them.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
image=python:3.12-slim
case "$(uname -m)" in arm64|aarch64) target=aarch64-unknown-linux-gnu ;; *) target=x86_64-unknown-linux-gnu ;; esac
skip_build=0
while [ $# -gt 0 ]; do
    case "$1" in
        --image) image="$2"; shift 2 ;;
        --target) target="$2"; shift 2 ;;
        --skip-build) skip_build=1; shift ;;
        -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
docker info >/dev/null 2>&1 || { echo "docker daemon is not running; skipping" >&2; exit 77; }
if [ "$skip_build" = 0 ]; then
    OUT_DIR="$repo/.scratch/platforms/dist" "$repo/packaging/linux/make-tarball.sh" --target "$target" --no-gui
fi
bin=""
for d in "$repo/target/xc/$target/release" "$repo/target/$target/release"; do
    if [ -x "$d/ladybirdd" ] && [ -x "$d/lb" ]; then bin=$d; break; fi
done
[ -n "$bin" ] || { echo "no $target ladybirdd/lb build found" >&2; exit 1; }
platform=linux/amd64
[ "${target%%-*}" = aarch64 ] && platform=linux/arm64

docker run --rm --network none --platform "$platform" \
    -v "$bin/ladybirdd:/usr/local/bin/ladybirdd:ro" -v "$bin/lb:/usr/local/bin/lb:ro" \
    -e LADYBIRD_NO_OSASCRIPT=1 "$image" bash -euo pipefail -c '
export LADYBIRD_HOME=$(mktemp -d) SHELL=/bin/bash
ok() { echo "ok   $*"; }
lb version
ladybirdd --port 0 >"$LADYBIRD_HOME/d.log" 2>&1 &
for _ in $(seq 100); do [ -S "$LADYBIRD_HOME/ladybird.sock" ] && break; sleep 0.05; done
[ -S "$LADYBIRD_HOME/ladybird.sock" ] || { cat "$LADYBIRD_HOME/d.log"; exit 1; }
ok "server up: $(lb server 2>/dev/null | head -1)"
p=$(lb run -l smoke -- bash -c "echo hello-from-linux; uname -sm; exit 7")
lb wait -t 10 smoke && rc=0 || rc=$?
[ "$rc" = 7 ] || { echo "exit code $rc, want 7"; exit 1; }
ok "run + wait (exit 7) pane $p"
out=$(lb capture -b smoke)
echo "$out" | grep -q hello-from-linux || { echo "capture: $out"; exit 1; }
echo "$out" | grep -q "Linux" || { echo "uname missing: $out"; exit 1; }
ok "capture: $(echo "$out" | grep Linux | head -1)"
lb run -l sh -- bash >/dev/null
lb send sh "cd /tmp && echo cwd-\$PWD"$'\''\n'\''
# (capture into a variable: `lb … | grep -q` would hit EPIPE under pipefail)
for _ in $(seq 50); do c=$(lb capture sh); case "$c" in *cwd-/tmp*) break ;; esac; sleep 0.1; done
case "$c" in *cwd-/tmp*) ;; *) echo "$c"; exit 1 ;; esac
ok "interactive bash + send"
lb ls >/dev/null && ok "ls"
st=$(lb call state.get)
n=$(echo "$st" | grep -o "\"p[0-9]*\"" | sort -u | wc -l)
[ "$n" -ge 2 ] && ok "state.get lists $n panes"
if command -v python3 >/dev/null; then
curl_ok=$(python3 -c "import json,urllib.request,os;sf=json.load(open(os.environ[\"LADYBIRD_HOME\"]+\"/server.json\"));print(json.load(urllib.request.urlopen(\"http://127.0.0.1:%d/health\"%sf[\"port\"]))[\"ok\"])")
[ "$curl_ok" = True ] && ok "HTTP /health"
fi
lb kill-server >/dev/null
for _ in $(seq 50); do [ -e "$LADYBIRD_HOME/server.json" ] || break; sleep 0.1; done
[ ! -e "$LADYBIRD_HOME/server.json" ] && ok "kill-server cleaned up"
echo "SMOKE PASS ($(uname -m), $(ldd --version | head -1))"
'
