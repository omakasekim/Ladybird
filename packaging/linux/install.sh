#!/bin/sh
# Install (or remove) a Ladybird Linux tarball into a prefix. No sudo, no network.
#   ./install.sh                 install into ~/.local
#   ./install.sh --prefix /opt/ladybird
#   ./install.sh --uninstall [--prefix DIR]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
prefix="${HOME}/.local"
uninstall=0
while [ $# -gt 0 ]; do
    case "$1" in
        --prefix) prefix="$2"; shift 2 ;;
        --prefix=*) prefix="${1#--prefix=}"; shift ;;
        --uninstall) uninstall=1; shift ;;
        -h|--help) sed -n '2,5p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
app=dev.ladybird.Ladybird
files="share/doc/ladybird/LICENSE share/doc/ladybird/THIRD-PARTY-NOTICES.txt bin/ladybird bin/ladybirdd bin/lb bin/lb-probe share/applications/$app.desktop share/metainfo/$app.metainfo.xml share/icons/hicolor/scalable/apps/$app.svg"
for s in 16 32 64 128 256 512; do files="$files share/icons/hicolor/${s}x${s}/apps/$app.png"; done
# Man pages (whatever this tarball ships) and shell completions.
for m in "$here"/share/man/man1/*.1; do
    if [ -e "$m" ]; then files="$files share/man/man1/$(basename "$m")"; fi
done
files="$files share/bash-completion/completions/lb share/zsh/site-functions/_lb share/fish/vendor_completions.d/lb.fish"

if [ "$uninstall" = 1 ]; then
    for f in $files; do rm -f "$prefix/$f"; done
    rm -f "$prefix/share/systemd/user/ladybirdd.service"
    echo "removed Ladybird from $prefix"
else
    for f in $files; do
        [ -e "$here/$f" ] || continue
        mkdir -p "$(dirname "$prefix/$f")"
        cp -f "$here/$f" "$prefix/$f"
    done
    chmod 755 "$prefix/bin/ladybird" "$prefix/bin/ladybirdd" "$prefix/bin/lb" "$prefix/bin/lb-probe" 2>/dev/null || true
    # Point the desktop entry at the installed binary when the prefix is not on PATH.
    if ! command -v ladybird >/dev/null 2>&1 || [ "$(command -v ladybird)" != "$prefix/bin/ladybird" ]; then
        sed -i "s|^Exec=ladybird|Exec=$prefix/bin/ladybird|; s|^TryExec=ladybird|TryExec=$prefix/bin/ladybird|" \
            "$prefix/share/applications/$app.desktop"
    fi
    mkdir -p "$prefix/share/systemd/user"
    sed "s|%h/.local/bin/ladybirdd|$prefix/bin/ladybirdd|" "$here/share/systemd/user/ladybirdd.service" \
        > "$prefix/share/systemd/user/ladybirdd.service"
    echo "installed Ladybird into $prefix (binaries in $prefix/bin)"
    case ":$PATH:" in *":$prefix/bin:"*) ;; *) echo "note: add $prefix/bin to PATH" ;; esac
    echo "next: lb init   (shell completion, a starter config, a theme, a health check)"
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$prefix/share/icons/hicolor" 2>/dev/null || true
exit 0
