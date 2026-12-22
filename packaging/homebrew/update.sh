#!/usr/bin/env bash
# Point the local cask and formula at a release: set the version, the sha256 of each asset found in
# dist/, and the cask's man page list. Publishes nothing and creates no tap.
#   packaging/homebrew/update.sh [VERSION]      (default: the workspace version)
# Assets it looks for (the GitHub release URL pattern the files use):
#   dist/Ladybird-<v>-macos-arm64.zip           made here from dist/Ladybird.app when missing (ditto)
#   dist/ladybird-<v>-aarch64-linux.tar.gz      packaging/linux/make-tarball.sh --target aarch64-unknown-linux-gnu
#   dist/ladybird-<v>-x86_64-linux.tar.gz       packaging/linux/make-tarball.sh
# A missing asset keeps its placeholder sha256 and is reported.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)
repo=$(cd "$here/../.." && pwd -P)
v=${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)}
dist=${DIST:-$repo/dist}
cask="$here/Casks/ladybird-terminal.rb"
formula="$here/Formula/ladybird-cli.rb"
zip="$dist/Ladybird-$v-macos-arm64.zip"
if [ ! -f "$zip" ] && [ -d "$dist/Ladybird.app" ] && command -v ditto >/dev/null 2>&1; then
    ditto -c -k --sequesterRsrc --keepParent "$dist/Ladybird.app" "$zip"
    echo "made $zip"
fi
sum() {
    if [ ! -f "$1" ]; then echo "missing $1 (sha256 left as is)" >&2; return 1; fi
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
# Replace the sha256 on the line tagged `# TAG` (formula) or the only sha256 (cask).
set_sha() { # file tag sha
    if [ -n "$2" ]; then
        sed -i.bak -E "s/sha256 \"[0-9a-f]{64}\" # $2\$/sha256 \"$3\" # $2/" "$1"
    else
        sed -i.bak -E "s/^  sha256 \"[0-9a-f]{64}\"\$/  sha256 \"$3\"/" "$1"
    fi
    rm -f "$1.bak"
}
for f in "$cask" "$formula"; do
    sed -i.bak -E "s/^  version \"[^\"]*\"\$/  version \"$v\"/" "$f" && rm -f "$f.bak"
done
if s=$(sum "$zip"); then set_sha "$cask" "" "$s"; set_sha "$formula" macos-arm64 "$s"; fi
for arch in aarch64 x86_64; do
    if s=$(sum "$dist/ladybird-$v-$arch-linux.tar.gz"); then set_sha "$formula" "$arch-linux" "$s"; fi
done
man="$dist/Ladybird.app/Contents/Resources/man/man1"
if [ -d "$man" ]; then
    list=$(mktemp)
    (cd "$man" && for p in *.1; do
        printf '  manpage "#{appdir}/Ladybird.app/Contents/Resources/man/man1/%s"\n' "$p"
    done) > "$list"
    awk -v list="$list" '
        /# >>> manpages/ { print; while ((getline l < list) > 0) print l; skip = 1; next }
        /# <<< manpages/ { skip = 0 }
        !skip { print }
    ' "$cask" > "$cask.new"
    mv "$cask.new" "$cask"
    rm -f "$list"
fi
echo "cask and formula now at $v"
if command -v ruby >/dev/null 2>&1; then ruby -c "$cask" >/dev/null && ruby -c "$formula" >/dev/null; fi
