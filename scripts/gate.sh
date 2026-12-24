#!/usr/bin/env bash
# Everything that has to be right before a release, in one run.
#
#   scripts/gate.sh                     all parts but the packages
#   scripts/gate.sh --packages          also build Ladybird.app and both Linux archives, and try each
#   scripts/gate.sh --only fmt,stubs    only these parts
#   scripts/gate.sh --skip browser      all but these; the summary names what was left out
#   scripts/gate.sh --keep-going        after a failed test the other test programs run too, to see all
#                                       failures at once
#   scripts/gate.sh --since TAG         `stubs` looks at the changes since TAG (default: the last tag)
#   scripts/gate.sh --out DIR           where the packages go (default: .scratch/gate/dist)
#
# Parts, in the order they run. Those of one step run side by side.
#   1  fmt       rustfmt changes nothing
#      stubs     no unfinished code and no forbidden placeholder is new, and no test that was there is
#                switched off with #[ignore] (gate-scan.py stubs)
#      names     no home path, user or computer name in the sources, and no file among them that git
#                ignores: it would be missing from the release (gate-scan.py names)
#      notices   THIRD-PARTY-NOTICES.txt is up to date
#      client    crates/lb-web/dist, which is built into ladybirdd, was made from these sources
#   2  clippy    no warning, tests and benches included; then all tests are compiled
#      release   the programs as they are shipped, and none of those names in them
#   3  tests     every test. The counts are what each program reports; one that ends without a report
#                has failed, and so has a test that skips itself (exceptions: MAY_SKIP in gate-scan.py)
#      limits    instructions and memory against bench/limits/limits.json (load does not change them)
#   4  browser   the web client in a headless, muted Chrome; a suite that skips itself has failed
#   5  packages  with --packages: made, scanned for names, and used in a throwaway home
#
# It stops at the first failure, says why, and ends with 1 (2: it could not start). No commit, no tag,
# no push, nothing installed, nothing opened.
#
# Everything is built anew in target/gate, so that nothing of an earlier build is in what is checked.
# That folder and the one for temporary files are deleted at the end, also when the gate fails or is
# stopped. The logs stay, .scratch/gate/<part>.log, and the packages if all of them are good. Before it
# builds, it removes old builds from target/ (scripts/sweep-builds.sh).
#
# The programs get a throwaway LADYBIRD_HOME. On macOS the tests and the packaged programs also run
# in a sandbox in which the real ~/.ladybird cannot be touched. Two things are outside of it: what
# sshd starts for a test, and the browser part (sshd and Chrome make sandboxes of their own). So
# names, sizes and times in ~/.ladybird are compared before and after every part that runs Ladybird.
#
# Env: GATE_JOBS (compilers at once, all parts together: 2 or more, default 8), LB_E2E_CHROME (the
# browser). No other LB_ or LADYBIRD_ variable reaches the parts.
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd -P) || exit 2
cd "$ROOT" || exit 2
LOGS="$ROOT/.scratch/gate"
BUILD="$ROOT/target/gate"
JOBS=${GATE_JOBS:-8}

cannot() {
    echo "gate: $1" >&2
    exit 2
}

# ---- what to do

ALL="fmt stubs names notices client clippy release tests limits browser packages"
only="" skip="" since="" packages=0 out="$LOGS/dist" keep_going=""
while [ $# -gt 0 ]; do
    case "$1" in
        --only | --skip | --since | --out) [ -n "${2:-}" ] || cannot "$1 needs a value" ;;
    esac
    case "$1" in
        --packages) packages=1; shift ;;
        --keep-going) keep_going=--no-fail-fast; shift ;;
        --only) only=${2//,/ }; shift 2 ;;
        --skip) skip=${2//,/ }; shift 2 ;;
        --since) since=$2; shift 2 ;;
        --out) out=$2; shift 2 ;;
        -h | --help) awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"; exit 0 ;;
        *) cannot "unknown argument: $1 (see --help)" ;;
    esac
done
has() { case " $1 " in *" $2 "*) return 0 ;; *) return 1 ;; esac; }
for p in $only $skip; do has "$ALL" "$p" || cannot "there is no part \"$p\" (parts: $ALL)"; done
parts="" left_out=""
for p in $ALL; do
    want=1
    if [ "$p" = packages ] && [ "$packages" = 0 ]; then want=0; fi
    if [ -n "$only" ]; then
        want=0
        if has "$only" "$p"; then want=1; fi
    fi
    if has "$skip" "$p"; then want=0; fi
    if [ "$want" = 1 ]; then parts="$parts $p"; else left_out="$left_out $p"; fi
done
[ -n "$parts" ] || cannot "nothing to do"

# ---- can it be done

case "$JOBS" in '' | *[!0-9]* | 0* | 1) cannot "GATE_JOBS is \"$JOBS\", not a number of 2 or more" ;; esac
# Two builds side by side share them.
HALF=$((JOBS / 2)) REST=$((JOBS - JOBS / 2))
for tool in cargo git python3; do
    command -v "$tool" >/dev/null 2>&1 || cannot "$tool is not installed"
done
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || cannot "Cargo.toml has no version"
mkdir -p "$LOGS" || cannot "cannot write to $LOGS"
if has "$parts" packages; then
    [ "$(uname -s)" = Darwin ] || cannot "the packages are made on macOS (Ladybird.app)"
    docker info >/dev/null 2>&1 || cannot "docker is not running, and the Linux packages are tried in it"
fi

# The user's own Ladybird, which no part may touch: where it is, and its real path.
OWN=$(cd "$HOME" && pwd -P)/.ladybird || cannot "there is no home folder"
REAL=$(cd "$OWN" 2>/dev/null && pwd -P) || REAL=$OWN
case "$OWN$REAL" in *[\"\\]*) cannot "the path of the home folder has a quote or a backslash in it" ;; esac
guarded() {
    if [ "$(uname -s)" != Darwin ]; then
        "$@"
        return
    fi
    sandbox-exec -p "(version 1)
(allow default)
(deny file-read* file-write* (subpath \"$OWN\") (subpath \"$REAL\"))
(deny process-exec (literal \"/usr/bin/open\") (literal \"/usr/bin/osascript\"))
; sshd puts its own child into a sandbox before a login. macOS refuses that inside this one, and no
; test could connect. So sshd alone is let out, and with it what it starts: see watched() below.
(allow process-exec (with no-sandbox) (literal \"/usr/sbin/sshd\"))" "$@"
}
# A guard that does not work must not go unnoticed.
if [ "$(uname -s)" = Darwin ]; then
    guarded /usr/bin/true || cannot "sandbox-exec does not work here"
    if [ -e "$REAL" ]; then
        case $(LC_ALL=C guarded /usr/bin/stat "$REAL" 2>&1) in
            *"Operation not permitted"*) ;;
            *) cannot "the sandbox does not protect $REAL" ;;
        esac
    fi
fi

# ---- running and stopping

# Ends what is left of the process groups with these leaders.
end_groups() {
    local pid left="" i
    for pid in "$@"; do kill -TERM -- "-$pid" 2>/dev/null; done
    for ((i = 0; i < 20; i++)); do
        left=""
        for pid in "$@"; do
            if kill -0 -- "-$pid" 2>/dev/null; then left="$left $pid"; fi
        done
        [ -n "$left" ] || return 0
        sleep 0.25
    done
    for pid in $left; do kill -KILL -- "-$pid" 2>/dev/null; done
}
# "part pid start" of what runs now. Every part leads a process group of its own.
running=()
stop_all() {
    local r pids=()
    [ ${#running[@]} -gt 0 ] || return 0
    for r in "${running[@]}"; do
        r=${r#* }
        pids+=("${r% *}")
    done
    running=()
    end_groups "${pids[@]}"
}
# Deletes what a run has built and written, `$1` being its folder in /tmp, as mktemp names it below.
throw_away() {
    local signal i pids
    case "$1" in /tmp/lb-gate.??????) ;; *) return ;; esac
    # A server that `lb` has started for a test leads a session of its own, so it is in no group above.
    # Its home is in that folder.
    for signal in TERM KILL; do
        for ((i = 0; i < 20; i++)); do
            pids=$(pgrep -f -- "$1/") || break 2
            # shellcheck disable=SC2086 # a list of numbers
            kill "-$signal" $pids 2>/dev/null
            sleep 0.25
        done
    done
    # Its shells may still write their history.
    for ((i = 0; i < 20; i++)); do
        rm -rf -- "$1" "${BUILD:?}" 2>/dev/null && return
        sleep 0.25
    done
    echo "gate: $1 or $BUILD could not be deleted" >&2
}
# The folder for the packages, if this run has made it: empty, it goes.
new_out=""
finish() {
    trap - EXIT INT TERM HUP
    stop_all
    throw_away "$WORK"
    [ -z "$new_out" ] || rmdir "$new_out" 2>/dev/null
    rm -f "$LOGS/lock/work" "$LOGS/lock/pid"
    rmdir "$LOGS/lock"
}

# One at a time: they would build in the same folder and disturb each other's timing.
if ! mkdir "$LOGS/lock" 2>/dev/null; then
    other=$(cat "$LOGS/lock/pid" 2>/dev/null)
    if [ -n "$other" ] && kill -0 "$other" 2>/dev/null; then
        cannot "another gate is running (pid $other)"
    fi
    # That one was killed, and had no time for this.
    throw_away "$(cat "$LOGS/lock/work" 2>/dev/null)"
fi
echo $$ >"$LOGS/lock/pid" || cannot "cannot write to $LOGS"
WORK=$(mktemp -d /tmp/lb-gate.XXXXXX) || cannot "no temporary folder"
trap finish EXIT
trap 'echo; echo "gate: stopped"; finish; exit 130' INT TERM HUP
echo "$WORK" >"$LOGS/lock/work"
rm -rf -- "${BUILD:?}" || cannot "cannot delete $BUILD, which an earlier run has left"

if has "$parts" packages; then
    [ -e "$out" ] || new_out=$out
    mkdir -p "$out" && [ -w "$out" ] || cannot "cannot write to $out"
    out=$(cd "$out" && pwd -P)
fi

# Only what is set here decides what is built and tested. (LB_E2E_ONLY=v9 would leave a quarter of
# the browser suite, LB_GOLDENS=update would store whatever is drawn.)
for v in $(compgen -v | grep -E '^(LB_|LADYBIRD_|CARGO_PROFILE_|RUST_TEST_)'); do
    [ "$v" = LB_E2E_CHROME ] || unset "$v"
done
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS CARGO_BUILD_TARGET
export CARGO_TARGET_DIR=$BUILD CARGO_BUILD_JOBS=$JOBS CARGO_INCREMENTAL=0 CARGO_NET_OFFLINE=true CARGO_TERM_COLOR=never
export GIT_OPTIONAL_LOCKS=0 TMPDIR="$WORK/tmp"
export LADYBIRD_HOME="$WORK/home" LADYBIRD_NO_OSASCRIPT=1 LADYBIRD_NO_NOTIFY=1
mkdir -m 700 "$LADYBIRD_HOME" "$TMPDIR" "$WORK/t" || cannot "cannot write to $WORK"
# As scripts/bundle-macos.sh builds them, letter for letter, so that nothing is built twice.
SHIP_FLAGS=" --remap-path-prefix=$ROOT=. --remap-path-prefix=$HOME=~"

# After a new version in Cargo.toml alone, cargo would correct Cargo.lock in the middle of the run.
if ! cargo metadata --locked --format-version 1 >/dev/null 2>"$WORK/metadata"; then
    grep -q 'lock file' "$WORK/metadata" \
        && cannot "Cargo.lock does not fit Cargo.toml: run cargo metadata --offline, which corrects it, and commit both"
    cannot "cargo metadata: $(grep -m1 '^error' "$WORK/metadata")"
fi

# A number for the state of the sources: a change in the middle of a run means that no single
# state was checked.
sources() {
    {
        git rev-parse HEAD
        git diff --no-ext-diff --binary HEAD
        git ls-files -z --others --exclude-standard | xargs -0 cksum
    } 2>&1 | cksum
}

seconds() {
    if [ "$1" -ge 60 ]; then printf '%d min %02d s' $(($1 / 60)) $(($1 % 60)); else printf '%d s' "$1"; fi
}

# ---- the parts: each has its own process, its output is the log, and `say` keeps the one line for
# the summary. A log can hold any bytes, so it is read in the C locale.

say() { printf '%s\n' "$*" >"$WORK/$PART.said"; }
first() { LC_ALL=C grep -a -m1 -E -- "$1" "${2:-$LOGS/$PART.log}"; }
more() { if [ "$1" -gt 1 ]; then echo " (and $(($1 - 1)) more)"; fi; }
# The compilers for a part: its share when that other part builds beside it, or else all of them.
share() { if has "$parts" "$2"; then echo "$1"; else echo "$JOBS"; fi; }

part_fmt() {
    local wrong
    cargo fmt --all --check -- --color never && { say "clean"; return 0; }
    wrong=$(cargo fmt --all --check -- -l 2>/dev/null | sed "s#$ROOT/##" | sort -u | head -5 | tr '\n' ' ')
    say "not formatted: ${wrong:-$(first '^(error|Error)')}"
    return 1
}

scan() {
    local found="$WORK/$PART.found"
    if python3 -I scripts/gate-scan.py "$@" >"$found"; then
        cat "$found"
        say "$(tail -1 "$found")"
        return 0
    fi
    cat "$found"
    say "$(head -1 "$found")$(more "$(grep -c '' "$found")")"
    return 1
}
part_stubs() { if [ -n "$since" ]; then scan stubs "$since"; else scan stubs; fi; }
part_names() { scan names; }

part_notices() {
    scripts/gen-notices.py --check && { say "up to date"; return 0; }
    say "THIRD-PARTY-NOTICES.txt is out of date, or a licence is missing (scripts/gen-notices.py)"
    return 1
}

part_client() {
    crates/lb-web/build.sh --check && { say "made from these sources"; return 0; }
    say "$(first 'not made from these sources|^error' || tail -1 "$LOGS/client.log")"
    return 1
}

# clippy and the tests share a target folder, which cargo locks: one after the other.
part_clippy() {
    local CARGO_BUILD_JOBS
    CARGO_BUILD_JOBS=$(share "$REST" release)
    export CARGO_BUILD_JOBS
    if ! nice cargo clippy --workspace --all-targets -- -D warnings; then
        say "$(first '^error')"
        return 1
    fi
    if { has "$parts" tests || has "$parts" browser; } && ! nice cargo test --workspace --no-run; then
        say "the tests do not compile: $(first '^error')"
        return 1
    fi
    say "no warnings"
}

part_release() {
    local b="$BUILD/release"
    if ! CARGO_BUILD_JOBS=$(share "$HALF" clippy) RUSTFLAGS=$SHIP_FLAGS nice cargo build --release -p lb_gui -p lb_server -p lb_cli; then
        say "$(first '^error')"
        return 1
    fi
    scan names "$b/ladybird" "$b/ladybirdd" "$b/lb" "$b/lb-probe"
}

# The process of a server that is at work in the user's own folder now, if there is one.
own_server() {
    local pid
    pid=$(LC_ALL=C sed -n 's/.*"pid": *\([0-9][0-9]*\).*/\1/p' "$REAL/server.json" 2>/dev/null | head -1)
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then echo "$pid"; fi
}

# Runs a part that starts Ladybird, and sees whether the user's own was left alone. No file of it is
# opened but server.json, for the number of the process.
watched() {
    local rc same servers said was="$WORK/$PART.folder" changes="$WORK/$PART.changes"
    python3 -I scripts/gate-scan.py folder "$REAL" >"$was" || { say "~/.ladybird: $(cat "$was")"; return 1; }
    servers=$(own_server)
    "$@" && rc=0 || rc=$?
    servers="$servers $(own_server)"
    python3 -I scripts/gate-scan.py folder "$REAL" "$was" >"$changes" && same=0 || same=$?
    [ "$same" != 0 ] || return "$rc"
    echo "~/.ladybird, compared with before:"
    cat "$changes"
    said=$(cat "$WORK/$PART.said" 2>/dev/null)
    if [ "$servers" != " " ]; then
        say "$said; NOT CHECKED: whether ~/.ladybird was left alone, a server of yours is at work in it"
        return "$rc"
    fi
    say "~/.ladybird was touched: $(head -1 "$changes")$(more "$(grep -c '' "$changes")")$([ "$rc" = 0 ] || echo "; and $said")"
    return 1
}

# The fonts of a Linux desktop, which one test of the window draws with. They stay in .scratch/ and
# come out of the image of packaging/linux/live. Without it that test skips itself: see the summary.
linux_fonts() {
    local f box to="$ROOT/.scratch/bidi/dejavu" image="ladybird-live:$(uname -m | sed 's/^arm64$/aarch64/')"
    if [ -f "$to/DejaVuSansMono.ttf" ] && [ -f "$to/DejaVuSans.ttf" ]; then return; fi
    box=$(docker create --pull=never "$image" true 2>/dev/null) || return
    mkdir -p "$to" "$WORK/fonts"
    for f in DejaVuSansMono.ttf DejaVuSans.ttf; do
        docker cp "$box:/usr/share/fonts/truetype/dejavu/$f" "$WORK/fonts/$f" && mv "$WORK/fonts/$f" "$to/$f"
    done
    docker rm "$box" >/dev/null
}

part_tests() { watched run_tests; }
run_tests() {
    local rc left
    linux_fonts
    # A folder of their own (with a short name: there are sockets in it), to see what they leave behind.
    CARGO_BUILD_JOBS=$(share $((JOBS - 1)) limits) TMPDIR="$WORK/t" LB_TEST_TMP="$WORK/t" \
        guarded cargo test --workspace $keep_going -- --show-output && rc=0 || rc=$?
    python3 -I scripts/gate-scan.py tests "$LOGS/tests.log" "$rc" >"$WORK/tests.found" && rc=0 || rc=1
    cat "$WORK/tests.found"
    left=$(cd "$WORK/t" && find . -mindepth 1 -maxdepth 1 | sed 's#^\./##')
    if [ -n "$left" ]; then
        printf 'Not deleted by the tests that made them:\n%s\n' "$left"
        left="; not deleted by its test: $(echo "$left" | head -1)$(more "$(echo "$left" | grep -c '')")"
    fi
    say "$(tail -1 "$WORK/tests.found")$left"
    return $rc
}

part_limits() {
    local rc
    if ! CARGO_BUILD_JOBS=$(share 1 tests) RUSTFLAGS=$SHIP_FLAGS nice cargo build --release -p lb_limits; then
        say "$(first '^error')"
        return 1
    fi
    "$BUILD/release/lb_limits" >"$WORK/limits" 2>&1 && rc=0 || rc=$?
    cat "$WORK/limits"
    case $rc in
        0) say "$(grep -cE ' [-+][0-9.]+%' "$WORK/limits") cases within their limits" ;;
        2) say "not checked: $(tail -1 "$WORK/limits")"; return 1 ;;
        *) say "$(grep -m1 -E 'SLOWER|not stored|not measured' "$WORK/limits" || tail -1 "$WORK/limits")"; return 1 ;;
    esac
}

part_browser() { watched run_browser; }
run_browser() {
    local rc said
    if ! nice cargo build -p lb_server --bin ladybirdd -p lb_cli --bin lb; then
        say "$(first '^error')"
        return 1
    fi
    rm -rf "$LOGS/browser"
    LB_E2E_OUT="$WORK/screenshots" scripts/web-e2e.sh --skip-build && rc=0 || rc=$?
    # The pictures of a run that failed stay beside its log.
    [ "$rc" = 0 ] || mv "$WORK/screenshots" "$LOGS/browser"
    said=$(LC_ALL=C grep -aE '^[0-9]+/[0-9]+ passed$' "$LOGS/browser.log" | tail -1)
    if [ "$rc" != 0 ]; then
        say "$(first '^(FAIL|web e2e:)' || echo "the suite ended with $rc")${said:+ ($said)}"
        return 1
    fi
    if [ -z "$said" ]; then
        say "the suite did not run: $(first '^SKIP')"
        return 1
    fi
    say "$said"
}

linux_package() {
    local arch=$1 folder=$2 log="$LOGS/packages-$1.log"
    CARGO_TARGET_DIR="$BUILD/$folder" CARGO_BUILD_JOBS=$3 OUT_DIR="$made" HOST_LB="$BUILD/release/lb" \
        packaging/linux/make-tarball.sh --target "$arch-unknown-linux-gnu" >"$log" 2>&1 \
        && packaging/linux/smoke-container.sh --tarball "$made/ladybird-$version-$arch-linux.tar.gz" >>"$log" 2>&1
}

part_packages() { watched run_packages; }
run_packages() {
    local a f rc busy left made="$BUILD/dist"
    if ! OUT_DIR="$made" nice scripts/bundle-macos.sh; then
        say "Ladybird.app: $(first '^(error|Error)' || tail -1 "$LOGS/packages.log")"
        return 1
    fi
    if ! guarded env HOME="$WORK" PATH="$made/Ladybird.app/Contents/MacOS:/usr/bin:/bin:/usr/sbin:/sbin" \
        packaging/smoke.sh "$version"; then
        say "Ladybird.app, tried in a new home: $(tail -1 "$LOGS/packages.log")"
        return 1
    fi
    linux_package aarch64 xc-arm "$HALF" &
    busy="aarch64:$!"
    linux_package x86_64 xc-x86 "$REST" &
    busy="$busy x86_64:$!"
    # The first that fails ends the part, and `step` ends the other.
    while [ -n "$busy" ]; do
        left=""
        for a in $busy; do
            if kill -0 "${a#*:}" 2>/dev/null; then
                left="$left $a"
                continue
            fi
            wait "${a#*:}" && rc=0 || rc=$?
            a=${a%:*}
            cat "$LOGS/packages-$a.log"
            if [ "$rc" != 0 ]; then
                say "Linux $a: $(first '^error' "$LOGS/packages-$a.log" || tail -1 "$LOGS/packages-$a.log")"
                return 1
            fi
        done
        busy=$left
        sleep 0.5
    done
    set -- "$made/Ladybird.app"
    for a in aarch64 x86_64; do
        f="ladybird-$version-$a-linux.tar.gz"
        (cd "$made" && shasum -a 256 -c "$f.sha256") || { say "$f: wrong checksum"; return 1; }
        # They were made by another lb than the one in there, which does not run here.
        mkdir "$WORK/$a" && tar -xzf "$made/$f" -C "$WORK/$a" \
            && diff -r "$made/Ladybird.app/Contents/Resources/man/man1" "$WORK/$a/${f%.tar.gz}/share/man/man1" \
            || { say "$f: its man pages are not those of Ladybird.app"; return 1; }
        set -- "$@" "$made/$f"
    done
    scan names "$@" || return 1
    # Only what has passed gets there. The app of an earlier run makes room.
    rm -rf -- "${out:?}/Ladybird.app"
    mv -f -- "$made"/* "$out/" || { say "$out: cannot be written to"; return 1; }
    say "Ladybird.app and Linux aarch64 and x86_64: used in a new home, now in $out"
}

# Runs parts side by side. Returns at the first failure, with the others stopped.
step() {
    local p r pid began rest failed="" now
    for p in "$@"; do
        has "$parts" "$p" || continue
        : >"$LOGS/$p.log"
        # With job control every part gets its own process group.
        set -m
        (
            set +m
            trap - EXIT INT TERM HUP
            PART=$p
            "part_$p"
        ) >"$LOGS/$p.log" 2>&1 </dev/null &
        pid=$!
        set +m
        running+=("$p $pid $SECONDS")
    done
    while [ ${#running[@]} -gt 0 ]; do
        rest=()
        for r in "${running[@]}"; do
            # shellcheck disable=SC2086 # three words
            set -- $r
            p=$1 pid=$2 began=$3
            if kill -0 "$pid" 2>/dev/null; then
                rest+=("$r")
                continue
            fi
            now=$((SECONDS - began))
            if wait "$pid" 2>/dev/null; then
                printf 'ok    %-9s %12s   %s\n' "$p" "$(seconds "$now")" "$(cat "$WORK/$p.said")"
            else
                failed=$p
                printf 'FAIL  %-9s %12s   %s\n' "$p" "$(seconds "$now")" \
                    "$(cat "$WORK/$p.said" 2>/dev/null || echo 'it ended without a reason')"
            fi
            # The part is over, and so is whatever it left running.
            end_groups "$pid"
        done
        running=(${rest[@]+"${rest[@]}"})
        if [ -n "$failed" ]; then
            stop_all
            echo
            echo "The end of $LOGS/$failed.log:"
            (export LC_ALL=C; tail -20 "$LOGS/$failed.log" | cut -c1-240 | sed 's/^/    /')
            return 1
        fi
        [ ${#running[@]} -eq 0 ] || sleep 0.2
    done
    if [ "$(sources)" != "$before" ]; then
        printf 'FAIL  %-9s %12s   %s\n' sources "" "files were changed while this ran, so no single state was checked"
        return 1
    fi
}

commit=$(git rev-parse --short HEAD) || cannot "this is not a git repository"
changed=$(git status --porcelain | grep -c '')
before=$(sources)
echo "Ladybird $version, $commit$([ "$changed" = 0 ] || echo " and $changed changed files"), load$(uptime | sed 's/.*load average[s]*://')"
for p in clippy release tests limits browser packages; do
    has "$parts" "$p" || continue
    # Not needed for this run, but nobody else does it. It is no fault if somebody builds there now.
    swept=$(scripts/sweep-builds.sh 2>&1 | tail -1)
    case "$swept" in "nothing older "*) ;; *) echo "Old builds in target/: $swept" ;; esac
    free_gb=$(df -Pk "$ROOT" | awk 'NR == 2 { print int($4 / 1048576) }')
    [ "$free_gb" -ge 20 ] || cannot "only $free_gb GB of disk space left; everything built takes up to 11"
    break
done
for s in "fmt stubs names notices client" "clippy release" "tests limits" browser packages; do
    # shellcheck disable=SC2086 # part names
    if ! step $s; then
        echo
        echo "GATE FAILED after $(seconds $SECONDS)."
        exit 1
    fi
done
echo
tests=""
if has "$parts" tests; then tests=" Tests: $(cat "$WORK/tests.said")."; fi
if has "$parts" browser; then tests="$tests Browser: $(cat "$WORK/browser.said")."; fi
if [ -n "$left_out" ]; then
    echo "PASSED in $(seconds $SECONDS), without:$left_out.$tests"
else
    echo "GATE PASSED in $(seconds $SECONDS).$tests"
fi
