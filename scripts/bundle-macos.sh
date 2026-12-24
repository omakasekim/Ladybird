#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd -P)"

usage() {
	cat <<'EOF'
Usage: bundle-macos.sh [OPTIONS]

Build and bundle Ladybird.app for macOS.

Options:
  --skip-build   Do not run cargo build; use existing binaries in TARGET_DIR.
  -h, --help     Show this help message and exit.

Environment variables:
  OUT_DIR        Output directory for Ladybird.app (default: <repo>/dist).
  TARGET_DIR     Directory containing release binaries (default: release in CARGO_TARGET_DIR,
                 or else in <repo>/target).
EOF
}

SKIP_BUILD=0
while [[ $# -gt 0 ]]; do
	case "$1" in
		--skip-build)
			SKIP_BUILD=1
			shift
			;;
		-h|--help)
			usage
			exit 0
			;;
		*)
			printf 'Error: unknown option: %s\n' "$1" >&2
			usage >&2
			exit 1
			;;
	esac
done

CARGO_TOML="${REPO_ROOT}/Cargo.toml"
PLIST_TEMPLATE="${REPO_ROOT}/packaging/Info.plist.in"
ICON_SRC="${REPO_ROOT}/assets/Ladybird.icns"

OUT_DIR="${OUT_DIR:-${REPO_ROOT}/dist}"
# Keep build-machine paths (home directory, checkout) out of the shipped binaries' panic messages.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$REPO_ROOT=. --remap-path-prefix=$HOME=~"
TARGET_DIR="${TARGET_DIR:-${CARGO_TARGET_DIR:-${REPO_ROOT}/target}/release}"

if [[ ! -f "${CARGO_TOML}" ]]; then
	printf 'Error: Cargo.toml not found at %s\n' "${CARGO_TOML}" >&2
	exit 1
fi

if [[ ! -f "${PLIST_TEMPLATE}" ]]; then
	printf 'Error: Info.plist template not found at %s\n' "${PLIST_TEMPLATE}" >&2
	exit 1
fi

VERSION="$(awk '
	/^\[workspace\.package\][[:space:]]*$/ { in_section = 1; next }
	/^\[/ { in_section = 0 }
	in_section && /^[[:space:]]*version[[:space:]]*=/ {
		sub(/^[^=]*=[[:space:]]*"/, "")
		sub(/".*$/, "")
		print
		exit
	}
' "${CARGO_TOML}")"

if [[ -z "${VERSION}" ]]; then
	printf 'Error: could not parse [workspace.package] version from %s\n' "${CARGO_TOML}" >&2
	exit 1
fi

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
	printf 'Building release binaries (version %s)...\n' "${VERSION}"
	cargo build --manifest-path "${CARGO_TOML}" --release -p lb_gui -p lb_server -p lb_cli
fi

BINARIES=(ladybird ladybirdd lb lb-probe)
for bin in "${BINARIES[@]}"; do
	if [[ ! -f "${TARGET_DIR}/${bin}" ]]; then
		printf 'Error: missing binary: %s\n' "${TARGET_DIR}/${bin}" >&2
		exit 1
	fi
done

if [[ -z "${OUT_DIR}" ]]; then
	printf 'Error: OUT_DIR must not be empty\n' >&2
	exit 1
fi

mkdir -p "${OUT_DIR}"
OUT_DIR_ABS="$(cd "${OUT_DIR}" && pwd -P)"
APP_DIR="${OUT_DIR_ABS}/Ladybird.app"
CONTENTS_DIR="${APP_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
RESOURCES_DIR="${CONTENTS_DIR}/Resources"

rm -rf "${APP_DIR}"
mkdir -p "${MACOS_DIR}" "${RESOURCES_DIR}"

for bin in "${BINARIES[@]}"; do
	install -m 755 "${TARGET_DIR}/${bin}" "${MACOS_DIR}/${bin}"
done

if [[ -f "${ICON_SRC}" ]]; then
	cp "${ICON_SRC}" "${RESOURCES_DIR}/Ladybird.icns"
else
	printf 'Warning: icon not found at %s; skipping Ladybird.icns\n' "${ICON_SRC}" >&2
fi

VERSION_ESCAPED="$(printf '%s' "${VERSION}" | sed -e 's/[\/&\\]/\\&/g')"
sed "s/@VERSION@/${VERSION_ESCAPED}/g" "${PLIST_TEMPLATE}" > "${CONTENTS_DIR}/Info.plist"
printf 'APPL????' > "${CONTENTS_DIR}/PkgInfo"

# Our licence, and those of everything linked into the programs.
"${SCRIPT_DIR}/gen-notices.py" --check
cp "${REPO_ROOT}/LICENSE" "${REPO_ROOT}/THIRD-PARTY-NOTICES.txt" "${RESOURCES_DIR}/"

# Man pages (Resources/man/man1) and shell completions (Resources/completions), from this lb.
"${SCRIPT_DIR}/gen-man.sh" "${RESOURCES_DIR}" "${MACOS_DIR}/lb"

codesign --force --deep --sign - "${APP_DIR}"
codesign --verify --deep --strict "${APP_DIR}"

BUNDLE_SIZE="$(du -sh "${APP_DIR}" | awk '{ print $1 }')"
printf 'Bundle created: %s (%s, version %s)\n' "${APP_DIR}" "${BUNDLE_SIZE}" "${VERSION}"
