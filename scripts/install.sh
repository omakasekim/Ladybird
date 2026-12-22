#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd -P)"

usage() {
	cat <<'EOF'
Usage: install.sh [OPTIONS]

Install or uninstall symlinks for lb (and optionally ladybirdd).

Options:
  --prefix DIR    Target directory for symlinks (default: ~/.local/bin).
  --from DIR      Source directory or Ladybird.app bundle path.
  --with-server   Also install a symlink for ladybirdd.
  --yes, -y       Skip the confirmation prompt.
  --dry-run       Print planned actions and exit without making changes.
  --uninstall     Remove symlinks that point into a Ladybird location.
  -h, --help      Show this help message and exit.
EOF
}

PREFIX_DIR="${HOME}/.local/bin"
FROM_DIR=""
WITH_SERVER=0
ASSUME_YES=0
DRY_RUN=0
UNINSTALL=0

while [[ $# -gt 0 ]]; do
	case "$1" in
		--prefix)
			if [[ $# -lt 2 ]]; then
				printf 'Error: --prefix requires a directory argument\n' >&2
				exit 1
			fi
			PREFIX_DIR="$2"
			shift 2
			;;
		--from)
			if [[ $# -lt 2 ]]; then
				printf 'Error: --from requires a directory argument\n' >&2
				exit 1
			fi
			FROM_DIR="$2"
			shift 2
			;;
		--with-server)
			WITH_SERVER=1
			shift
			;;
		--yes|-y)
			ASSUME_YES=1
			shift
			;;
		--dry-run)
			DRY_RUN=1
			shift
			;;
		--uninstall)
			UNINSTALL=1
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

# Strip trailing slash except for root "/".
normalize_dir() {
	local d="$1"
	while [[ "${d}" != "/" && "${d}" == */ ]]; do
		d="${d%/}"
	done
	printf '%s' "${d}"
}

abs_dir() {
	local d="$1"
	if [[ -d "${d}" ]]; then
		(cd "${d}" && pwd -P)
	else
		local parent base
		parent="$(dirname "${d}")"
		base="$(basename "${d}")"
		if [[ "${parent}" == "${d}" ]]; then
			printf '%s' "${d}"
		else
			printf '%s/%s' "$(abs_dir "${parent}")" "${base}"
		fi
	fi
}

abs_path() {
	local p="$1"
	local dir base
	dir="$(dirname "${p}")"
	base="$(basename "${p}")"
	printf '%s/%s' "$(abs_dir "${dir}")" "${base}"
}

nearest_existing_dir() {
	local d="$1"
	while [[ ! -e "${d}" && "${d}" != "/" ]]; do
		d="$(dirname "${d}")"
	done
	printf '%s' "${d}"
}

is_prefix_writable() {
	local d="$1"
	if [[ -e "${d}" ]]; then
		[[ -d "${d}" && -w "${d}" ]]
	else
		local ancestor
		ancestor="$(nearest_existing_dir "${d}")"
		[[ -d "${ancestor}" && -w "${ancestor}" ]]
	fi
}

is_on_path() {
	local target
	target="$(normalize_dir "$1")"
	local IFS=':'
	local entry
	for entry in ${PATH}; do
		entry="$(normalize_dir "${entry}")"
		if [[ "${entry}" == "${target}" ]]; then
			return 0
		fi
	done
	return 1
}

quote_sh() {
	printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

confirm() {
	if [[ "${ASSUME_YES}" -eq 1 ]]; then
		return 0
	fi
	printf 'Proceed? [y/N] '
	local reply=""
	if ! IFS= read -r reply; then
		reply=""
	fi
	case "${reply}" in
		y|Y|yes|YES|Yes)
			return 0
			;;
		*)
			printf 'Aborted.\n'
			return 1
			;;
	esac
}

PREFIX_DIR="$(normalize_dir "${PREFIX_DIR}")"
PREFIX_ABS="$(normalize_dir "$(abs_dir "${PREFIX_DIR}")")"

is_ladybird_target() {
	local raw_target="$1"
	local link_dir="$2"
	local resolved=""

	if [[ "${raw_target}" == /* ]]; then
		resolved="$(abs_path "${raw_target}")"
	else
		resolved="$(abs_path "${link_dir}/${raw_target}")"
	fi

	case "${resolved}" in
		*/Ladybird.app/Contents/MacOS/lb|*/Ladybird.app/Contents/MacOS/ladybirdd)
			return 0
			;;
		"${REPO_ROOT}/dist/"*|"${REPO_ROOT}/target/release/"*)
			return 0
			;;
	esac

	if [[ -n "${FROM_DIR_ABS:-}" ]]; then
		case "${resolved}" in
			"${FROM_DIR_ABS}/lb"|"${FROM_DIR_ABS}/ladybirdd"|"${FROM_DIR_ABS}/Contents/MacOS/lb"|"${FROM_DIR_ABS}/Contents/MacOS/ladybirdd")
				return 0
				;;
		esac
	fi

	return 1
}

FROM_DIR_ABS=""
if [[ -n "${FROM_DIR}" ]]; then
	if [[ ! -d "${FROM_DIR}" ]]; then
		printf 'Error: --from directory does not exist: %s\n' "${FROM_DIR}" >&2
		exit 1
	fi
	FROM_DIR_ABS="$(normalize_dir "$(abs_dir "${FROM_DIR}")")"
fi

if [[ "${UNINSTALL}" -eq 1 ]]; then
	TO_REMOVE=()
	SKIPPED=()
	for bin in lb ladybirdd; do
		link="${PREFIX_ABS}/${bin}"
		if [[ -L "${link}" ]]; then
			target="$(readlink "${link}")"
			if is_ladybird_target "${target}" "${PREFIX_ABS}"; then
				TO_REMOVE+=("${link}")
			else
				SKIPPED+=("${link} (symlink points outside Ladybird: ${target})")
			fi
		elif [[ -e "${link}" ]]; then
			SKIPPED+=("${link} (not a symlink)")
		fi
	done

	if [[ "${#SKIPPED[@]}" -gt 0 ]]; then
		for msg in "${SKIPPED[@]}"; do
			printf 'Skipping: %s\n' "${msg}"
		done
	fi

	if [[ "${#TO_REMOVE[@]}" -eq 0 ]]; then
		printf 'Nothing to uninstall in %s.\n' "${PREFIX_ABS}"
		exit 0
	fi

	printf 'Plan (uninstall from %s):\n' "${PREFIX_ABS}"
	for link in "${TO_REMOVE[@]}"; do
		printf '  rm %s -> %s\n' "${link}" "$(readlink "${link}")"
	done

	if [[ "${DRY_RUN}" -eq 1 ]]; then
		exit 0
	fi

	if ! is_prefix_writable "${PREFIX_ABS}"; then
		printf 'Error: target directory is not writable: %s\n' "${PREFIX_ABS}" >&2
		printf 'You can run:\n' >&2
		for link in "${TO_REMOVE[@]}"; do
			printf '  sudo rm -- %s\n' "$(quote_sh "${link}")" >&2
		done
		exit 1
	fi

	if ! confirm; then
		exit 1
	fi

	for link in "${TO_REMOVE[@]}"; do
		rm -- "${link}"
		printf 'Removed %s\n' "${link}"
	done
	exit 0
fi

# Install mode: locate source binaries.
SOURCE_DIR=""
if [[ -n "${FROM_DIR_ABS}" ]]; then
	if [[ -d "${FROM_DIR_ABS}/Contents/MacOS" ]]; then
		SOURCE_DIR="${FROM_DIR_ABS}/Contents/MacOS"
	else
		SOURCE_DIR="${FROM_DIR_ABS}"
	fi
else
	CANDIDATES=(
		"${REPO_ROOT}/dist/Ladybird.app/Contents/MacOS"
		"/Applications/Ladybird.app/Contents/MacOS"
		"${REPO_ROOT}/target/release"
	)
	for cand in "${CANDIDATES[@]}"; do
		if [[ -f "${cand}/lb" ]]; then
			SOURCE_DIR="${cand}"
			break
		fi
	done
fi

if [[ -z "${SOURCE_DIR}" || ! -f "${SOURCE_DIR}/lb" ]]; then
	printf 'Error: could not find lb binary.\n' >&2
	printf 'Checked:\n' >&2
	if [[ -n "${FROM_DIR_ABS}" ]]; then
		printf '  %s\n' "${FROM_DIR_ABS}" >&2
	else
		printf '  %s\n' "${REPO_ROOT}/dist/Ladybird.app/Contents/MacOS" >&2
		printf '  %s\n' "/Applications/Ladybird.app/Contents/MacOS" >&2
		printf '  %s\n' "${REPO_ROOT}/target/release" >&2
	fi
	printf 'Run scripts/bundle-macos.sh first or pass --from DIR.\n' >&2
	exit 1
fi

BINS=(lb)
if [[ "${WITH_SERVER}" -eq 1 ]]; then
	if [[ ! -f "${SOURCE_DIR}/ladybirdd" ]]; then
		printf 'Error: missing binary: %s/ladybirdd\n' "${SOURCE_DIR}" >&2
		exit 1
	fi
	BINS+=(ladybirdd)
fi

printf 'Plan (install to %s):\n' "${PREFIX_ABS}"
if [[ ! -d "${PREFIX_ABS}" ]]; then
	printf '  mkdir -p %s\n' "${PREFIX_ABS}"
fi
for bin in "${BINS[@]}"; do
	printf '  ln -sf %s %s\n' "${SOURCE_DIR}/${bin}" "${PREFIX_ABS}/${bin}"
done

WRITABLE=1
if ! is_prefix_writable "${PREFIX_ABS}"; then
	WRITABLE=0
	printf 'Warning: target directory is not writable: %s\n' "${PREFIX_ABS}" >&2
	printf 'You can run:\n' >&2
	if [[ ! -d "${PREFIX_ABS}" ]]; then
		printf '  sudo mkdir -p -- %s\n' "$(quote_sh "${PREFIX_ABS}")" >&2
	fi
	for bin in "${BINS[@]}"; do
		printf '  sudo ln -sf -- %s %s\n' "$(quote_sh "${SOURCE_DIR}/${bin}")" "$(quote_sh "${PREFIX_ABS}/${bin}")" >&2
	done
fi

if ! is_on_path "${PREFIX_ABS}"; then
	printf 'Warning: %s is not on your PATH.\n' "${PREFIX_ABS}" >&2
	printf 'Add it with: export PATH="%s:$PATH"\n' "${PREFIX_ABS}" >&2
fi

if [[ "${DRY_RUN}" -eq 1 ]]; then
	exit 0
fi

if [[ "${WRITABLE}" -eq 0 ]]; then
	exit 1
fi

if ! confirm; then
	exit 1
fi

mkdir -p "${PREFIX_ABS}"
for bin in "${BINS[@]}"; do
	ln -sf -- "${SOURCE_DIR}/${bin}" "${PREFIX_ABS}/${bin}"
	printf 'Installed %s -> %s\n' "${PREFIX_ABS}/${bin}" "${SOURCE_DIR}/${bin}"
done
