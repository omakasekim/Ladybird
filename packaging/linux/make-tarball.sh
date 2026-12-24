#!/usr/bin/env bash
# Build Ladybird for Linux and pack ladybird-<version>-<arch>-linux.tar.gz.
#
#   packaging/linux/make-tarball.sh                          # for this computer; on a Mac for x86_64
#   packaging/linux/make-tarball.sh --target aarch64-unknown-linux-gnu
#   packaging/linux/make-tarball.sh --skip-build             # pack existing binaries
#   packaging/linux/make-tarball.sh --no-gui                 # server + CLI only (headless hosts)
#
# For the computer it runs on it uses plain cargo; the programs then need the glibc of that computer,
# or a newer one. Otherwise (macOS, another processor) it cross-links with `cargo zigbuild` if
# installed, else with `zig cc` wrappers; glibc floor 2.28 (Debian 10, RHEL 8, Ubuntu 20.04).
# The GUI links no system libraries: Wayland, X11, Vulkan and EGL are loaded at run time.
# Env: OUT_DIR (default <repo>/dist), GLIBC (the newest version the programs may need; default 2.28 for a
# cross build, else that of this computer), CARGO_BUILD_JOBS (default 4),
# CARGO_TARGET_DIR (zig path default: <repo>/target/xc), HOST_LB (an lb of these sources that runs here;
# the man pages of a cross build come from it. Default: one that scripts/gen-man.sh finds or builds).
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
target=x86_64-unknown-linux-gnu
if [ "$(uname -s)" = Linux ]; then target=$(rustc -vV | sed -n 's/^host: //p'); fi
skip_build=0
gui=1
while [ $# -gt 0 ]; do
    case "$1" in
        --target) target="$2"; shift 2 ;;
        --target=*) target="${1#--target=}"; shift ;;
        --skip-build) skip_build=1; shift ;;
        --no-gui) gui=0; shift ;;
        -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done
arch=${target%%-*}
case "$target" in *-linux-gnu) ;; *) echo "only *-linux-gnu targets are supported" >&2; exit 2 ;; esac
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -1)
out=${OUT_DIR:-$repo/dist}
glibc=${GLIBC:-2.28}
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
# Keep build-machine paths (home directory, checkout) out of the shipped binaries' panic messages.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$repo=. --remap-path-prefix=$HOME=~"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
pkgs=(-p lb_server -p lb_cli)
bins=(ladybirdd lb lb-probe)
if [ "$gui" = 1 ]; then pkgs+=(-p lb_gui); bins+=(ladybird); fi

# Cross builds get their own target dir: a second rustc in the shared one fails with E0514.
if [ "$(uname -s)" != Linux ] && command -v rustup >/dev/null 2>&1; then
    export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$repo/target/xc}
fi

if [ "$skip_build" = 0 ]; then
    if [ "$(uname -s)" = Linux ] && [ "$(uname -m)" = "$arch" ]; then
        nice -n 15 cargo build --release --target "$target" "${pkgs[@]}"
    elif cargo zigbuild --help >/dev/null 2>&1; then
        nice -n 15 cargo zigbuild --release --target "$target.$glibc" "${pkgs[@]}"
    elif command -v zig >/dev/null 2>&1; then
        wrap="$tmp/wrap"
        mkdir "$wrap"
        ztarget="$arch-linux-gnu.$glibc"
        cat > "$wrap/cc" <<WRAP
#!/bin/sh
# zig cc for $ztarget; drops the --target flags cc-rs/rustc add (zig has its own).
for a in "\$@"; do shift; case "\$a" in --target=*|-target|-Wl,--fix-cortex-a53-843419) ;; *) set -- "\$@" "\$a" ;; esac; done
exec zig cc -target $ztarget "\$@"
WRAP
        printf '#!/bin/sh\nexec zig ar "$@"\n' > "$wrap/ar"
        chmod +x "$wrap/cc" "$wrap/ar"
        t=$(echo "$target" | tr 'a-z-' 'A-Z_')
        tl=$(echo "$target" | tr '-' '_')
        export "CC_$tl=$wrap/cc" "AR_$tl=$wrap/ar" "CARGO_TARGET_${t}_LINKER=$wrap/cc"
        # rustup's cargo carries the cross std; Homebrew's rust does not.
        if command -v rustup >/dev/null 2>&1; then
            rustup target add "$target" >/dev/null
            PATH="$(dirname "$(rustup which cargo)"):$PATH"
        fi
        nice -n 15 cargo build --release --target "$target" "${pkgs[@]}"
    else
        echo "cross-building needs cargo-zigbuild or zig (or run this on Linux)" >&2
        exit 1
    fi
fi

name="ladybird-$version-$arch-linux"
stage="$tmp/stage"
root="$stage/$name"
app=dev.ladybird.Ladybird
mkdir -p "$root/bin" "$root/share/applications" "$root/share/metainfo" \
    "$root/share/icons/hicolor/scalable/apps" "$root/share/systemd/user"
for b in "${bins[@]}"; do
    src="${CARGO_TARGET_DIR:-$repo/target}/$target/release/$b"
    [ -x "$src" ] || { echo "missing $src (build first or drop --skip-build)" >&2; exit 1; }
    install -m 755 "$src" "$root/bin/$b"
done
# The glibc the programs need is read from them, not assumed: the newest version they name.
floor=$({ LC_ALL=C grep -aoh 'GLIBC_[0-9][0-9.]*' "$root"/bin/* || true; } | sed 's/GLIBC_//' |
    sort -t. -k1,1n -k2,2n | tail -1)
[ -n "$floor" ] || { echo "the programs name no glibc version: not built for $target?" >&2; exit 1; }
if [ -n "${GLIBC:-}" ] && [ "$(printf '%s\n' "$GLIBC" "$floor" | sort -t. -k1,1n -k2,2n | tail -1)" != "$GLIBC" ]; then
    echo "the programs need glibc $floor, and GLIBC allows $GLIBC" >&2
    exit 1
fi
# Man pages and shell completions. They are the same on every platform, so when the target lb
# cannot run here (a cross build) gen-man.sh uses a host build of lb instead.
gen="$tmp/gen"
host_lb=${HOST_LB:-}
if "$root/bin/lb" __man --help >/dev/null 2>&1; then host_lb="$root/bin/lb"; fi
"$repo/scripts/gen-man.sh" "$gen" "$host_lb" >/dev/null
mkdir -p "$root/share/man/man1" "$root/share/bash-completion/completions" \
    "$root/share/zsh/site-functions" "$root/share/fish/vendor_completions.d"
install -m 644 "$gen"/man/man1/*.1 "$root/share/man/man1/"
install -m 644 "$gen/completions/lb.bash" "$root/share/bash-completion/completions/lb"
install -m 644 "$gen/completions/_lb" "$root/share/zsh/site-functions/_lb"
install -m 644 "$gen/completions/lb.fish" "$root/share/fish/vendor_completions.d/lb.fish"
here="$repo/packaging/linux"
# Our licence, and those of everything linked into the programs.
"$repo/scripts/gen-notices.py" --check
mkdir -p "$root/share/doc/ladybird"
install -m 644 "$repo/LICENSE" "$repo/THIRD-PARTY-NOTICES.txt" "$root/share/doc/ladybird/"
install -m 644 "$here/$app.desktop" "$root/share/applications/"
install -m 644 "$here/$app.metainfo.xml" "$root/share/metainfo/"
install -m 644 "$here/ladybirdd.service" "$root/share/systemd/user/"
install -m 755 "$here/install.sh" "$root/install.sh"
install -m 644 "$repo/assets/icon.svg" "$root/share/icons/hicolor/scalable/apps/$app.svg"
for s in 16 32 64 128 256 512; do
    if [ -f "$repo/assets/png/icon-$s.png" ]; then
        mkdir -p "$root/share/icons/hicolor/${s}x${s}/apps"
        install -m 644 "$repo/assets/png/icon-$s.png" "$root/share/icons/hicolor/${s}x${s}/apps/$app.png"
    fi
done
cat > "$root/README" <<TXT
Ladybird $version for Linux ($arch, glibc >= $floor)

  ./install.sh                 # into ~/.local (bin, desktop entry, icons, systemd user unit)
  ./install.sh --prefix DIR    # elsewhere
  ./install.sh --uninstall

Run: ladybird (GUI; Wayland or X11, Vulkan or OpenGL), lb (CLI), ladybirdd (server).
Then: lb init (shell completion, a starter init.lua, a theme, lb doctor). man lb for the CLI.
lb-probe is the GPU and font probe that lb doctor runs.
Optional: systemctl --user enable --now ladybirdd
TXT
mkdir -p "$out"
tarball="$out/$name.tar.gz"
# Neither the name of whoever packs it nor macOS's own files (._name) belong in it.
if tar --version | grep -q bsdtar; then
    owner=(--uid 0 --gid 0 --uname root --gname root --no-xattrs --no-mac-metadata)
else
    owner=(--owner=root:0 --group=root:0)
fi
COPYFILE_DISABLE=1 tar -C "$stage" "${owner[@]}" -czf "$tarball" "$name"
if command -v sha256sum >/dev/null 2>&1; then
    (cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
else
    (cd "$out" && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
fi
echo "$tarball ($(du -h "$tarball" | cut -f1), glibc >= $floor)"
