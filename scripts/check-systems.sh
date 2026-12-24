#!/usr/bin/env bash
# Does Ladybird still type-check for the systems on which nobody has run it yet? Nothing is linked, and
# nothing runs.
#
#   scripts/check-systems.sh                            # Windows and FreeBSD
#   scripts/check-systems.sh x86_64-unknown-freebsd     # one of them
#
# For macOS and Linux. Needs rustup, for the standard library of the other system, and zig
# (https://ziglang.org), for the C code in the programs (Lua, SQLite, ring): its C compiler has the headers of
# both systems. Builds in target/xc, or in CARGO_TARGET_DIR.
#
# Exit 0: they do. 1: one of them does not, or a tool is missing. 2: wrong arguments.
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
    -h | --help) awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"; exit 0 ;;
esac
[ $# -gt 0 ] || set -- x86_64-pc-windows-gnu x86_64-unknown-freebsd
for tool in rustup zig; do
    command -v "$tool" >/dev/null || { echo "$tool is missing (see --help)" >&2; exit 1; }
done
# Homebrew's compiler has no library for other systems, and it cannot share a folder with that of rustup (E0514).
PATH="$(dirname "$(rustup which cargo)"):$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/xc}"

tools=$(mktemp -d)
trap 'rm -rf "$tools"' EXIT
printf '#!/bin/sh\nexec zig ar "$@"\n' >"$tools/ar"
failed=""
for target in "$@"; do
    # zig calls them by other names.
    case "$target" in
        *-pc-windows-gnu) zig=${target%%-*}-windows-gnu ;;
        *-unknown-freebsd) zig=${target%%-*}-freebsd ;;
        *) echo "$target: only *-pc-windows-gnu and *-unknown-freebsd" >&2; exit 2 ;;
    esac
    # Without the name that builds of C code add for clang.
    cat >"$tools/cc-$target" <<CC
#!/bin/sh
for a in "\$@"; do shift; case "\$a" in --target=*) ;; *) set -- "\$@" "\$a" ;; esac; done
exec zig cc -target $zig "\$@"
CC
    chmod +x "$tools/ar" "$tools/cc-$target"
    rustup target add "$target"
    name=${target//-/_}
    echo "---- $target"
    env "CC_$name=$tools/cc-$target" "AR_$name=$tools/ar" \
        cargo check --locked -p lb_server -p lb_cli -p lb_gui --target "$target" || failed="$failed $target"
done
[ -z "$failed" ] || { echo "does not type-check for:$failed" >&2; exit 1; }
