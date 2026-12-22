#!/usr/bin/env bash
set -euo pipefail

ORIG_PWD="${PWD}"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"

resolve_path() {
    local path="$1"
    if [[ "${path}" = /* ]]; then
        printf '%s\n' "${path}"
    else
        printf '%s/%s\n' "${ORIG_PWD}" "${path}"
    fi
}

if [[ -n "${ICON_SVG:-}" ]]; then
    ICON_SVG_PATH="$(resolve_path "${ICON_SVG}")"
else
    ICON_SVG_PATH="${REPO_ROOT}/assets/icon.svg"
fi

if [[ -n "${TRAY_SVG:-}" ]]; then
    TRAY_SVG_PATH="$(resolve_path "${TRAY_SVG}")"
else
    TRAY_SVG_PATH="${REPO_ROOT}/assets/icon-tray.svg"
fi

if [[ -n "${PNG_DIR:-}" ]]; then
    PNG_DIR_PATH="$(resolve_path "${PNG_DIR}")"
else
    PNG_DIR_PATH="${REPO_ROOT}/assets/png"
fi

if [[ -n "${ICNS_OUT:-}" ]]; then
    ICNS_OUT_PATH="$(resolve_path "${ICNS_OUT}")"
else
    ICNS_OUT_PATH="${REPO_ROOT}/assets/Ladybird.icns"
fi

cd -- "${REPO_ROOT}"

if [[ ! -f "${ICON_SVG_PATH}" ]]; then
    printf 'make-icons: input SVG not found: %s\n' "${ICON_SVG_PATH}" >&2
    exit 1
fi

if ! command -v iconutil >/dev/null 2>&1; then
    printf 'make-icons: iconutil not found in PATH\n' >&2
    exit 1
fi

export CARGO_TARGET_DIR="${REPO_ROOT}/.scratch/E-cli/icon-target"
ICON_RENDER_BIN="${CARGO_TARGET_DIR}/release/icon-render"
ICONSET_DIR="${REPO_ROOT}/.scratch/E-cli/Ladybird.iconset"

cargo build --release --manifest-path "${REPO_ROOT}/packaging/icon-render/Cargo.toml"

mkdir -p -- "${PNG_DIR_PATH}"
mkdir -p -- "$(dirname -- "${ICNS_OUT_PATH}")"

for size in 16 32 64 128 256 512 1024; do
    "${ICON_RENDER_BIN}" "${ICON_SVG_PATH}" "${PNG_DIR_PATH}/icon-${size}.png" "${size}"
done

# 16 px gets a simplified drawing (bigger shell, no eyes) so it stays legible.
SMALL_SVG_PATH="${REPO_ROOT}/assets/icon-small.svg"
if [[ -z "${ICON_SVG:-}" && -f "${SMALL_SVG_PATH}" ]]; then
    "${ICON_RENDER_BIN}" "${SMALL_SVG_PATH}" "${PNG_DIR_PATH}/icon-16.png" 16
fi

rm -rf -- "${ICONSET_DIR}"
mkdir -p -- "${ICONSET_DIR}"

cp -- "${PNG_DIR_PATH}/icon-16.png" "${ICONSET_DIR}/icon_16x16.png"
cp -- "${PNG_DIR_PATH}/icon-32.png" "${ICONSET_DIR}/icon_16x16@2x.png"
cp -- "${PNG_DIR_PATH}/icon-32.png" "${ICONSET_DIR}/icon_32x32.png"
cp -- "${PNG_DIR_PATH}/icon-64.png" "${ICONSET_DIR}/icon_32x32@2x.png"
cp -- "${PNG_DIR_PATH}/icon-128.png" "${ICONSET_DIR}/icon_128x128.png"
cp -- "${PNG_DIR_PATH}/icon-256.png" "${ICONSET_DIR}/icon_128x128@2x.png"
cp -- "${PNG_DIR_PATH}/icon-256.png" "${ICONSET_DIR}/icon_256x256.png"
cp -- "${PNG_DIR_PATH}/icon-512.png" "${ICONSET_DIR}/icon_256x256@2x.png"
cp -- "${PNG_DIR_PATH}/icon-512.png" "${ICONSET_DIR}/icon_512x512.png"
cp -- "${PNG_DIR_PATH}/icon-1024.png" "${ICONSET_DIR}/icon_512x512@2x.png"

iconutil -c icns -o "${ICNS_OUT_PATH}" "${ICONSET_DIR}"

if [[ -f "${TRAY_SVG_PATH}" ]]; then
    for size in 16 32 44; do
        "${ICON_RENDER_BIN}" "${TRAY_SVG_PATH}" "${PNG_DIR_PATH}/tray-${size}.png" "${size}"
    done
fi

printf 'make-icons: wrote %s and PNGs in %s\n' "${ICNS_OUT_PATH}" "${PNG_DIR_PATH}"
