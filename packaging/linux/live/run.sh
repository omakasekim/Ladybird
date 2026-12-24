#!/usr/bin/env bash
# Run the real Ladybird GUI inside a Linux container on a virtual display (Xvfb :99 or sway,
# 1280x800, Mesa llvmpipe/lavapipe), drive it with keys and mouse and save frames as PNG files.
# Nothing appears on the host's screen.
#
#   packaging/linux/live/run.sh [SCENARIO] [--skip-build] [--rebuild-image] [--target TRIPLE]
#
# SCENARIO: all (default), smoke, backends, text, chrome, korean, clipboard, ime, images, bidi,
# faults (server killed, full disk), fleet, notify, wayland (an older image needs --rebuild-image).
# Frames and logs: .scratch/linux-live/<SCENARIO>/ (results.txt has PASS/FAIL lines).
# Needs a running Docker daemon (it never starts Docker Desktop; exits 77 without one).
# The image build needs the network once; the run itself uses --network none.
# Binaries: cross-built with packaging/linux/make-tarball.sh (cargo zigbuild or zig) unless
# --skip-build, then taken from target/xc/<triple>/release or target/<triple>/release.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
scenario=all
skip_build=0
rebuild=0
case "$(uname -m)" in arm64|aarch64) target=aarch64-unknown-linux-gnu ;; *) target=x86_64-unknown-linux-gnu ;; esac
while [ $# -gt 0 ]; do
    case "$1" in
        --skip-build) skip_build=1; shift ;;
        --rebuild-image) rebuild=1; shift ;;
        --target) target="$2"; shift 2 ;;
        -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
        -*) echo "unknown argument: $1" >&2; exit 2 ;;
        *) scenario="$1"; shift ;;
    esac
done
docker info >/dev/null 2>&1 || { echo "docker daemon is not running; skipping" >&2; exit 77; }
platform=linux/amd64
[ "${target%%-*}" = aarch64 ] && platform=linux/arm64
image=ladybird-live:${target%%-*}

if [ "$rebuild" = 1 ] || ! docker image inspect "$image" >/dev/null 2>&1; then
    nice -n 15 docker build --platform "$platform" -t "$image" "$here"
fi
if [ "$skip_build" = 0 ]; then
    OUT_DIR="$repo/.scratch/linux-live/dist" CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-3} \
        "$repo/packaging/linux/make-tarball.sh" --target "$target"
fi
bin=""
for d in "$repo/target/xc/$target/release" "$repo/target/$target/release"; do
    if [ -x "$d/ladybird" ] && [ -x "$d/ladybirdd" ] && [ -x "$d/lb" ]; then bin=$d; break; fi
done
[ -n "$bin" ] || { echo "no $target ladybird/ladybirdd/lb build found" >&2; exit 1; }

out="$repo/.scratch/linux-live/$scenario"
rm -rf "$out" && mkdir -p "$out"
chmod 777 "$out"    # the user in the container has a number of its own
stage="$repo/.scratch/linux-live/bin"
rm -rf "$stage" && mkdir -p "$stage"
cp "$bin/ladybird" "$bin/ladybirdd" "$bin/lb" "$stage/"
# --hostname: frames and prompts carry a generic name, never the host's.
nice -n 10 docker run --rm --network none --platform "$platform" --hostname ladybird \
    --shm-size 256m --tmpfs /small:size=6m,mode=1777 -e TZ=UTC -e IME_DELAY \
    -v "$stage:/opt/ladybird/bin:ro" -v "$here:/live:ro" -v "$out:/out" \
    "$image" bash /live/inside.sh "$scenario" && rc=0 || rc=$?
echo "frames in $out"
exit $rc
