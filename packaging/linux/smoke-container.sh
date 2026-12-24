#!/usr/bin/env bash
# Headless Linux smoke test: ladybirdd + lb inside a throwaway container (no GUI, no display).
#
#   packaging/linux/smoke-container.sh [--image IMAGE] [--target TRIPLE] [--skip-build]
#   packaging/linux/smoke-container.sh --tarball FILE [--image IMAGE]
#
# Needs a running Docker daemon (it never starts Docker Desktop) and an image that is on this
# machine for the platform (it never downloads one). Defaults: the host's arch (aarch64 on Apple
# silicon, x86_64 elsewhere) and python:3.12-slim (any glibc >= 2.28 image with bash works).
# Binaries come from target/xc/<triple>/release (cross build) or target/<triple>/release; pass
# --skip-build to reuse them. With --tarball the archive is unpacked, installed with its install.sh,
# used from there and uninstalled again. What is tried: packaging/smoke.sh.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
image=python:3.12-slim
case "$(uname -m)" in arm64|aarch64) target=aarch64-unknown-linux-gnu ;; *) target=x86_64-unknown-linux-gnu ;; esac
skip_build=0
tarball=""
while [ $# -gt 0 ]; do
    case "$1" in
        --image) image="$2"; shift 2 ;;
        --target) target="$2"; shift 2 ;;
        --tarball) tarball="$2"; shift 2 ;;
        --skip-build) skip_build=1; shift ;;
        -h|--help) sed -n '2,13p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
docker info >/dev/null 2>&1 || { echo "docker daemon is not running; skipping" >&2; exit 77; }
if [ -n "$tarball" ]; then
    [ -f "$tarball" ] || { echo "$tarball: not there" >&2; exit 1; }
    tarball=$(cd "$(dirname "$tarball")" && pwd)/$(basename "$tarball")
    name=$(basename "$tarball" .tar.gz)
    version=$(echo "$name" | sed -n 's/^ladybird-\(.*\)-[^-]*-linux$/\1/p')
    arch=$(echo "$name" | sed -n 's/^ladybird-.*-\([^-]*\)-linux$/\1/p')
    [ -n "$version" ] && [ -n "$arch" ] || { echo "$name: not the name of a Ladybird archive" >&2; exit 1; }
else
    arch=${target%%-*}
    version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)
    if [ "$skip_build" = 0 ]; then
        OUT_DIR="$repo/.scratch/platforms/dist" "$repo/packaging/linux/make-tarball.sh" --target "$target" --no-gui
    fi
    bin=""
    for d in "$repo/target/xc/$target/release" "$repo/target/$target/release"; do
        if [ -x "$d/ladybirdd" ] && [ -x "$d/lb" ]; then bin=$d; break; fi
    done
    [ -n "$bin" ] || { echo "no $target ladybirdd/lb build found" >&2; exit 1; }
fi
platform=linux/amd64
[ "$arch" = aarch64 ] && platform=linux/arm64
# --init: a shell as the first process of a container ignores the signal that ends this script.
run=(docker run --rm --init --pull=never --network none --platform "$platform"
    -v "$repo/packaging/smoke.sh:/smoke.sh:ro")
if [ -z "$tarball" ]; then
    "${run[@]}" -v "$bin/ladybirdd:/usr/local/bin/ladybirdd:ro" -v "$bin/lb:/usr/local/bin/lb:ro" \
        "$image" bash /smoke.sh "$version"
    exit
fi
"${run[@]}" -v "$tarball:/$name.tar.gz:ro" -e NAME="$name" -e VERSION="$version" "$image" bash -euo pipefail -c '
cd "$(mktemp -d)"
tar -xzf "/$NAME.tar.gz" 2>tar.err || { cat tar.err; exit 1; }
[ ! -s tar.err ] || { echo "tar complains: $(head -1 tar.err)"; exit 1; }
odd=$(find . -name "._*" -o ! -user root | head -3)
[ -z "$odd" ] || { echo "files of the computer that packed it: $odd"; exit 1; }
before=$(find "$HOME" | sort)
"./$NAME/install.sh" >/dev/null
echo "ok   installed: $(find "$HOME/.local" -type f | wc -l) files"
for f in bin/ladybird bin/lb-probe share/man/man1/lb.1 share/doc/ladybird/LICENSE \
    share/doc/ladybird/THIRD-PARTY-NOTICES.txt share/applications/dev.ladybird.Ladybird.desktop; do
    [ -s "$HOME/.local/$f" ] || { echo "$f is missing after the installation"; exit 1; }
done
export PATH="$HOME/.local/bin:$PATH"
missing=$(for b in lb ladybirdd ladybird lb-probe; do ldd "$HOME/.local/bin/$b"; done | grep "not found" || true)
[ -z "$missing" ] || { echo "libraries: $missing"; exit 1; }
bash /smoke.sh "$VERSION" >smoke.out || { cat smoke.out; exit 1; }
sed \$d smoke.out
"./$NAME/install.sh" --uninstall >/dev/null
left=$(comm -13 <(echo "$before") <(find "$HOME" ! -type d | sort) | head -3)
[ -z "$left" ] || { echo "left after --uninstall: $left"; exit 1; }
echo "ok   uninstalled"
tail -1 smoke.out
'
