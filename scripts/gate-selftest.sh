#!/usr/bin/env bash
# Does every part of scripts/gate.sh fail when it should?
#
#   scripts/gate-selftest.sh             the quick cases, about a minute
#   scripts/gate-selftest.sh --all       also those that compile, about half an hour
#   scripts/gate-selftest.sh NAME...     only these cases (see `case_` below)
#
# In a throwaway copy of the repository, with the changes that are not committed yet, one fault at a
# time is put in, and the gate has to end with 1 and name it. After every run nothing but its logs may
# be left. The repository itself is only read. The copy is in target/ and is removed at the end, also
# when this is stopped.
# `own_home`, `no_docker` and `packages` need macOS, as the packages do.
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd -P) || exit 2
mkdir -p "$ROOT/target" || exit 2
WORK=$(mktemp -d "$ROOT/target/gate-selftest.XXXXXX") && echo $$ >"$WORK/pid" || exit 2
TREE="$WORK/tree"
gate=""
finish() {
    trap - EXIT INT TERM HUP
    if [ -n "$gate" ]; then
        kill -TERM "$gate" 2>/dev/null
        wait "$gate" 2>/dev/null
    fi
    case "$WORK" in "$ROOT"/target/gate-selftest.??????) rm -rf -- "${WORK:?}" ;; esac
}
trap finish EXIT
trap 'finish; exit 130' INT TERM HUP
# One that was killed could not clean up.
for d in "$ROOT"/target/gate-selftest.??????; do
    [ ! -s "$d/pid" ] || kill -0 "$(cat "$d/pid")" 2>/dev/null || rm -rf -- "$d"
done

QUICK="fmt stubs switched_off plain_name placeholder names ignored archive notices client lockfile guard empty_run no_docker
    changed_meanwhile locked stopped killed sweep selftest"
SLOW="clippy tests silent skipped interrupted own_home limits browser browser_skipped release packages"
case "${1:-}" in
    -h | --help) awk 'NR > 1 { if (!/^#/) exit; sub(/^# ?/, ""); print }' "$0"; exit 0 ;;
    --all) cases="$QUICK $SLOW" ;;
    '') cases=$QUICK ;;
    *) cases=$* ;;
esac

# ---- the copy: what is committed, with its tags, and what is not yet

git clone --quiet --no-hardlinks "$ROOT" "$TREE" || exit 2
cd "$TREE" || exit 2
(cd "$ROOT" && git ls-files -z --modified --others --exclude-standard) | while IFS= read -r -d '' f; do
    if [ -e "$ROOT/$f" ]; then
        mkdir -p "$(dirname "$f")" && cp -p "$ROOT/$f" "$f"
    else
        rm -f -- "$f"
    fi
done
# In the copy only. Neither the user's hooks nor their key have a part in it.
keep() {
    git add --all && git -c user.name=gate -c user.email=gate@example.com -c commit.gpgsign=false \
        -c core.hooksPath=/dev/null commit --quiet --allow-empty --message "$1"
}
keep "as it is" || exit 2

# ---- tools

failed=0
wrong() {
    failed=$((failed + 1))
    printf 'WRONG %-20s %s\n' "$1" "$2"
}
# What a run has left behind. The logs may stay, the fonts too (`linux_fonts` in gate.sh), and what a
# case itself has put there (`mine`).
mine=""
in_tmp() { ls -d /tmp/lb-gate.?????? 2>/dev/null; }
before=$(in_tmp)
left_behind() {
    {
        find target -mindepth 1 -maxdepth 2 2>/dev/null
        find .scratch -mindepth 1 ! -path .scratch/gate ! -path '.scratch/gate/*.log' ! -path '.scratch/bidi*' \
            ! -path "$mine" 2>/dev/null
        comm -13 <(echo "$before") <(in_tmp)
    } | tr '\n' ' '
}
# Runs the gate and expects `code` and, in what it prints, `text`. Then the fault is taken out.
expect() {
    local name=$1 code=$2 text=$3 rc left
    shift 3
    scripts/gate.sh "$@" >"$WORK/out" 2>&1 &
    gate=$!
    wait "$gate" && rc=0 || rc=$?
    gate=""
    left=$(left_behind)
    if [ -n "$left" ]; then
        wrong "$name" "it has left behind: $left"
    elif [ "$rc" = "$code" ] && grep -qE -- "$text" "$WORK/out"; then
        printf 'ok    %-20s %s\n' "$name" "$(grep -m1 -E -- "$text" "$WORK/out" | tr -s ' ' | cut -c1-170)"
    else
        wrong "$name" "ended with $rc instead of $code, or did not say \"$text\":"
        tail -25 "$WORK/out" | sed 's/^/      /'
    fi
    git checkout --quiet -- . && git clean --quiet -fd
}
# Changes a file, and sees that it did: a fault that does not fit any more would test nothing.
change() {
    cp "$1" "$WORK/was" && sed "$2" "$WORK/was" >"$1"
    if cmp -s "$1" "$WORK/was"; then
        echo "the fault for $1 does not fit it any more: $2" >&2
        exit 2
    fi
}
# Changes a file while a part of the gate is at work: as soon as its log is there (-e), or has
# something in it (-s).
meanwhile() {
    rm -f ".scratch/gate/$2.log"
    (
        for _ in $(seq 2400); do
            [ "$1" ".scratch/gate/$2.log" ] && break
            sleep 0.05
        done
        printf '\n' >>"$3"
    ) &
}
# A test for lb_ai, and only the two smallest crates in the workspace: a case about the tests does not
# need all of them.
small_test() {
    change Cargo.toml 's|^members = .*|members = ["crates/lb-ai", "crates/lb-common"]|'
    # The shorter Cargo.lock now, and not in the middle of the gate. (No cache: it would be in target/.)
    if ! CARGO_CACHE_RUSTC_INFO=0 CARGO_NET_OFFLINE=true cargo metadata --format-version 1 >/dev/null 2>"$WORK/metadata"; then
        cat "$WORK/metadata" >&2
        exit 2
    fi
    printf '\n#[cfg(test)]\nmod gate_probe {\n    #[test]\n    fn %s() {\n        %s\n    }\n}\n' "$1" "$2" \
        >>crates/lb-ai/src/lib.rs
}
# A home folder with a Ladybird in it, for HOME: never the user's own.
someone() {
    SOMEONE="$WORK/someone"
    mkdir -p "$SOMEONE/.ladybird/sessions" && printf '{}\n' >"$SOMEONE/.ladybird/state.json"
    # What cargo needs of the real one.
    export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
}

# ---- the quick cases

case_fmt() {
    printf 'fn  crooked( ){ }\n' >>crates/lb-common/src/lib.rs
    expect fmt 1 '^FAIL +fmt .*not formatted: .*lb-common/src/lib.rs' --only fmt
}
case_stubs() {
    printf '// TO''DO: write this\n' >>crates/lb-common/src/lib.rs
    expect stubs 1 '^FAIL +stubs .*lb-common/src/lib.rs:[0-9]+: unfinished' --only stubs
    printf 'def f():\n    pa''ss\n' >scripts/new.py
    expect stubs-python 1 '^FAIL +stubs .*scripts/new.py:2: an empty body' --only stubs
}
case_switched_off() {
    change crates/lb-common/src/testdir.rs '1,/#\[test\]/s/^\( *\)#\[test\]$/&\
\1#[ignore = "slow"]/'
    expect switched_off 1 '^FAIL +stubs .*testdir.rs:[0-9]+: switches off a test that was there: [a-z_]+$' --only stubs
}
case_plain_name() {
    # In a test it is nobody's problem.
    printf 'fn f() {\n    std::process::Command::new("/usr/bin/git");\n}\n#[cfg(test)]\nmod tests {\n    fn g() {\n        std::process::Command::new("git");\n    }\n}\n' >crates/lb-common/src/new.rs
    expect plain_name-allowed 0 '^PASSED' --only stubs
    printf 'fn f() {\n    std::process::Command::new("git");\n}\n' >crates/lb-common/src/new.rs
    expect plain_name 1 '^FAIL +stubs .*lb-common/src/new.rs:2: a program by its plain name' --only stubs
}
case_placeholder() {
    # The four that are allowed, and one that is not.
    printf 'id = "REPLACE_UUID"\nip = "REPLACE_SERVER_IP"\nk = "REPLACE_PUBLIC_KEY"\ns = "REPLACE_SHORT_ID"\n' >scripts/new.toml
    expect placeholder-allowed 0 '^PASSED' --only stubs
    printf 'key = "REPLACE_API_KEY"\n' >scripts/new.toml
    expect placeholder 1 '^FAIL +stubs .*scripts/new.toml:1: a placeholder that is not one of the four' --only stubs
}
case_names() {
    printf 'see %s/notes\n' "$HOME" >docs/new.md
    expect names 1 '^FAIL +names .*docs/new.md:1: <home>' --only names
    printf 'made on %s\n' "$(hostname)" >docs/new.md
    expect names-computer 1 '^FAIL +names .*docs/new.md:1: <computer>' --only names
}
# A file that a test could need, and that never gets into the release (*.log in .gitignore).
case_ignored() {
    echo x >crates/lb-common/src/recorded.log
    expect ignored 1 '^FAIL +names .*crates/lb-common/src/recorded.log: git ignores it' --only names
    rm -f crates/lb-common/src/recorded.log
}
case_archive() {
    # Inside a compressed file inside an archive, as in the packages.
    mkdir docs/new && printf '%s' "$HOME" | gzip >docs/new/page.gz && (cd docs && zip -qr new.zip new && rm -r new)
    expect names-packed 1 '^FAIL +names .*docs/new.zip!new/page.gz!:1: <home>' --only names
}
case_notices() {
    printf 'one more line\n' >>THIRD-PARTY-NOTICES.txt
    expect notices 1 '^FAIL +notices .*out of date' --only notices
}
# A change in the web client that nobody built, or a file that no build made.
case_client() {
    printf '\n' >>crates/lb-web/src/lib.rs
    expect client-source 1 '^FAIL +client .*not made from these sources \(src/lib.rs \)' --only client
    printf 'new' | gzip >crates/lb-web/dist/lb_web_bg.wasm.gz
    expect client-built 1 '^FAIL +client .*not made from these sources \(dist/lb_web_bg.wasm \)' --only client
}
# The version was raised, and Cargo.lock still has the old one.
case_lockfile() {
    change Cargo.toml '/^\[workspace.package\]/,/^\[/s/^version = .*/version = "99.0.0"/'
    expect lockfile 2 'Cargo.lock does not fit Cargo.toml' --only client
}
case_guard() {
    someone
    change scripts/gate.sh '/^(deny file-read\* file-write\*/d'
    HOME=$SOMEONE expect guard 2 'the sandbox does not protect .*/someone/.ladybird' --only stubs
}
case_empty_run() {
    expect empty_run 2 'nothing to do' --only fmt --skip fmt
    expect unknown_part 2 'there is no part "tset"' --only tset
}
# Nobody can try the Linux packages without Docker. That is no reason to leave them out without a word.
case_no_docker() {
    mkdir -p "$WORK/bin" && printf '#!/bin/sh\nexit 1\n' >"$WORK/bin/docker" && chmod +x "$WORK/bin/docker"
    PATH="$WORK/bin:$PATH" expect no_docker 2 'docker is not running' --packages --only packages
    # With it, but without an app: the folder that was made for the packages goes again.
    printf '#!/bin/sh\nexit 0\n' >"$WORK/bin/docker"
    change scripts/bundle-macos.sh 's/^set -euo pipefail$/&; echo "error: seeded"; exit 1/'
    PATH="$WORK/bin:$PATH" expect no_app 1 '^FAIL +packages .*Ladybird.app: error: seeded' --packages --only packages
}
case_changed_meanwhile() {
    meanwhile -e names docs/speed.md
    expect changed_meanwhile 1 '^FAIL +sources .*files were changed while this ran' --only names
    wait
}
case_locked() {
    mine='.scratch/gate/lock*'
    mkdir -p .scratch/gate/lock && echo $$ >.scratch/gate/lock/pid
    expect locked 2 "another gate is running \(pid $$\)" --only stubs
    rm -f .scratch/gate/lock/pid && rmdir .scratch/gate/lock
    mine=""
}
# Starts the gate and waits for its part, which leads a process group of its own.
part=""
start() {
    part=""
    scripts/gate.sh "$@" >"$WORK/out" 2>&1 &
    gate=$!
    for _ in $(seq 400); do
        part=$(ps -axo pid=,pgid=,ppid= | awk -v gate="$gate" '$3 == gate && $1 == $2 { print $1; exit }')
        [ -z "$part" ] || break
        sleep 0.05
    done
}
# Ends the gate as somebody would who closes the window, and sees whether something goes on or stays.
stopped() {
    local name=$1 rc left
    kill -TERM "$gate"
    wait "$gate" && rc=0 || rc=$?
    gate=""
    left=$(left_behind; ps -axo pgid=,pid= | awk -v part="$part" '$1 == part { print "process " $2 }')
    if [ "$rc" = 130 ] && [ -n "$part" ] && [ -z "$left" ]; then
        printf 'ok    %-20s %s\n' "$name" "ended with 130, nothing left"
    else
        wrong "$name" "ended with $rc, its part was \"$part\", left: $left"
    fi
}
case_stopped() {
    start --only names
    stopped stopped
}
# Killed, it cannot clean up. The next one does it.
case_killed() {
    start --only names
    kill -KILL "$gate" "-$part"
    wait "$gate" 2>/dev/null
    gate=""
    mkdir -p target/gate/debug
    [ -n "$(left_behind)" ] || wrong killed "there was nothing to clean up"
    expect killed 0 '^PASSED' --only stubs
}
# Old builds of our own crates go. Everything else stays, and nothing goes while somebody builds there or
# runs tests.
swept() {
    local name=$1 code=$2 text=$3 stay=$4 rc said there
    said=$(scripts/sweep-builds.sh --wait 1 2>&1) && rc=0 || rc=$?
    there=$(cd target && find . -type f ! -name '.cargo*' | sort | tr '\n' ' ')
    if [ "$rc" = "$code" ] && echo "$said" | grep -qE -- "$text" && [ "$there" = "$stay" ]; then
        printf 'ok    %-20s %s\n' "$name" "$(echo "$said" | tail -1 | cut -c1-170)"
    else
        wrong "$name" "ended with $rc, said \"$said\", there is still: $there"
    fi
}
case_sweep() {
    local b=target/debug/build all pid
    mkdir -p $b/lb_term/{old,new} $b/lb_former/old $b/serde/old target/release/build/ladybird_x/old \
        target/debug/incremental/lb_term-1/s target/other/debug/build/lb_term/old
    find target -type d \( -name old -o -name new -o -name s \) -exec touch {}/file \;
    printf '#!/bin/sh\nwhile :; do sleep 0.2; done\n' >$b/lb_term/old/test && chmod +x $b/lb_term/old/test
    head -c 3000000 /dev/zero >$b/lb_former/old/file
    find target -exec touch -t 202001010000 {} +
    touch $b/lb_term/new/file target/debug/.cargo-build-lock target/debug/.cargo-lock target/release/.cargo-lock
    all=$(cd target && find . -type f ! -name '.cargo*' | sort | tr '\n' ' ')

    python3 -I -c 'import fcntl, sys, time
f = open(sys.argv[1], "r+")
fcntl.flock(f, fcntl.LOCK_EX)
print("held", flush=True)
time.sleep(60)' target/debug/.cargo-build-lock >"$WORK/held" &
    pid=$!
    for _ in $(seq 100); do [ -s "$WORK/held" ] && break; sleep 0.05; done
    swept sweep-build 1 'a build is running: nothing removed' "$all"
    kill "$pid" && wait "$pid" 2>/dev/null
    "$TREE/$b/lb_term/old/test" &
    pid=$!
    swept sweep-test 1 'something from there is running .*: nothing removed' "$all"
    kill "$pid" && wait "$pid" 2>/dev/null
    swept sweep 0 'target/debug: 3 old builds removed, 3 MB' \
        "./debug/build/lb_term/new/file ./debug/build/serde/old/file ./other/debug/build/lb_term/old/file "
    [ ! -e $b/lb_former ] || wrong sweep "the folder of a package without a build is still there"
    rm -rf -- "${TREE:?}/target"
}
# This script, stopped in the middle, takes its copy away as well, and that of one that was killed.
case_selftest() {
    local pid rc left
    sleep 0 &
    pid=$!
    wait "$pid"
    mkdir -p target/gate-selftest.killed && echo "$pid" >target/gate-selftest.killed/pid
    scripts/gate-selftest.sh stubs >"$WORK/out" 2>&1 &
    pid=$!
    for _ in $(seq 400); do
        # shellcheck disable=SC2144 # there is one at most
        [ -e target/gate-selftest.??????/tree/Cargo.toml ] && break
        sleep 0.05
    done
    ls -d target/gate-selftest.??????/tree >/dev/null 2>&1 || wrong selftest "it has not made a copy"
    kill -TERM "$pid"
    wait "$pid" && rc=0 || rc=$?
    left=$(left_behind)
    if [ "$rc" = 130 ] && [ -z "$left" ]; then
        printf 'ok    %-20s %s\n' selftest "ended with 130, nothing left"
    else
        wrong selftest "ended with $rc, left: $left"
    fi
}

# ---- those that compile

case_clippy() {
    small_test unused 'let v = vec![1]; assert_eq!(v.len() == 0, false);'
    expect clippy 1 '^FAIL +clippy .*error: ' --only clippy
}
case_tests() {
    small_test seeded_fault 'assert_eq!(1, 2);'
    expect tests 1 '^FAIL +tests .*gate_probe::seeded_fault FAILED in lb_ai src/lib.rs; [0-9]+ tests passed' --only tests
}
# A test program that ends with success before its tests have reported.
case_silent() {
    small_test quits 'std::process::exit(0);'
    expect silent 1 '^FAIL +tests .*lb_ai src/lib.rs ended without a report' --only tests
}
# A test that finds something missing, does nothing, and passes. For want of fish that is allowed.
case_skipped() {
    small_test draws 'println!("SKIP: no GPU adapter");'
    expect skipped 1 '^FAIL +tests .*gate_probe::draws skipped itself: SKIP: no GPU adapter' --only tests
    small_test writes 'eprintln!("skipping fish test: fish not on PATH");'
    expect skipped-fish 0 '^PASSED .*; 1 of them did nothing: writes\.' --only tests
}
# Stopped in the middle of a test. What it has written goes, and so does what it has started outside
# of its process group, as `lb` starts a server.
case_interrupted() {
    local server="" work
    small_test waits 'use std::os::unix::process::CommandExt;
        let dir = std::env::var("LB_TEST_TMP").unwrap();
        assert!(std::env::temp_dir().starts_with(&dir));
        std::fs::write(format!("{dir}/written"), "x").unwrap();
        let mut server = std::process::Command::new("sh");
        server.args(["-c", "while :; do sleep 0.2; done", &format!("{dir}/home")]);
        server.process_group(0).spawn().unwrap().wait().unwrap();'
    start --only tests
    for _ in $(seq 2400); do
        if work=$(cat .scratch/gate/lock/work 2>/dev/null); then server=$(pgrep -f "$work/t/home" | head -1); fi
        [ -z "$server" ] || break
        sleep 0.1
    done
    stopped interrupted
    if [ -z "$server" ]; then
        wrong interrupted "the test has started nothing: $(tail -3 .scratch/gate/tests.log)"
    elif kill -0 "$server" 2>/dev/null; then
        wrong interrupted "what the test has started goes on (process $server)"
        kill "$server"
    fi
    git checkout --quiet -- . && git clean --quiet -fd
}
# The user's own Ladybird: a test can neither read nor write it, and what happens to it from outside
# of the sandbox is noticed.
case_own_home() {
    local pid
    someone
    small_test is_refused 'let own = format!("{}/.ladybird", std::env::var("HOME").unwrap());
        let read = std::fs::read(format!("{own}/state.json")).unwrap_err();
        let written = std::fs::write(format!("{own}/probe"), "x").unwrap_err();
        assert_eq!([read.kind(), written.kind()], [std::io::ErrorKind::PermissionDenied; 2]);'
    HOME=$SOMEONE expect own-home-guarded 0 '^PASSED .*Tests: [0-9]+ passed, 0 failed' --only tests
    [ ! -e "$SOMEONE/.ladybird/probe" ] || wrong own-home-guarded "the test has written there"

    # The server that wrote server.json has ended.
    sleep 0 &
    pid=$!
    wait "$pid"
    printf '{\n  "pid": %s,\n  "port": 1\n}\n' "$pid" >"$SOMEONE/.ladybird/server.json"
    small_test passes 'assert_eq!(1, 1);'
    meanwhile -s tests "$SOMEONE/.ladybird/state.json"
    HOME=$SOMEONE expect own-home-touched 1 '^FAIL +tests .*~/.ladybird was touched: state.json changed' --only tests
    wait

    # The same while a server is at work there: then the change says nothing.
    printf '{\n  "pid": %s,\n  "port": 1\n}\n' $$ >"$SOMEONE/.ladybird/server.json"
    small_test passes 'assert_eq!(1, 1);'
    meanwhile -s tests "$SOMEONE/.ladybird/state.json"
    HOME=$SOMEONE expect own-home-in-use 0 '^PASSED .*NOT CHECKED: whether ~/.ladybird was left alone' --only tests
    wait
}
case_limits() {
    python3 -I - "$TREE/bench/limits/limits.json" <<'PY' || exit 2
import json, sys
figures = json.load(open(sys.argv[1]))
for group in figures.values():
    group["terminal"]["feed plain"] *= 0.8
json.dump(figures, open(sys.argv[1], "w"), indent=2)
PY
    expect limits 1 '^FAIL +limits .*feed plain .*SLOWER' --only limits
}
# The client leaves the token in the address bar.
case_browser() {
    change crates/lb-web/web/app.js 's/history\.replaceState(/void (/'
    gzip -9 -n -c crates/lb-web/web/app.js >crates/lb-web/dist/app.js.gz
    expect browser 1 '^FAIL +browser .*FAIL fragment token is stripped from the address bar' --only browser
}
case_browser_skipped() {
    LB_E2E_CHROME=/nowhere/chrome expect browser_skipped 1 '^FAIL +browser .*did not run: SKIP' --only browser
}
case_release() {
    # A path of this computer in a program, as a dependency without the remapping would leave it.
    change crates/lb-cli/src/main.rs 's/^fn main() /#[used]\
static GATE_PROBE: \&str = concat!(env!("HOME"), "\/build");\
\
&/'
    expect release 1 '^FAIL +release .*release/lb: <home>' --only release
}
case_packages() {
    local left
    if ! docker info >/dev/null 2>&1; then
        wrong packages "not tried: docker is not running"
        return
    fi
    # A file that never gets into the archives.
    change packaging/linux/make-tarball.sh 's/^    install -m 755 "\$src" .*/    [ "$b" = lb-probe ] || &/'
    expect packages 1 '^FAIL +packages .*Linux .*bin/lb-probe is missing' --only packages
    # One of the two failed first, and the other must not go on.
    left=$(pgrep -f "$TREE"; docker ps -q --filter "volume=$TREE/packaging/smoke.sh")
    if [ -n "$left" ]; then wrong packages-ended "still there: $left"; else printf 'ok    %-20s nothing goes on\n' packages-ended; fi
}

for c in $cases; do
    if ! declare -F "case_$c" >/dev/null; then
        echo "there is no case \"$c\" (cases: $QUICK $SLOW)" >&2
        exit 2
    fi
done
for c in $cases; do "case_$c"; done
echo
if [ "$failed" = 0 ]; then
    echo "Every fault was found."
else
    echo "$failed went wrong."
    exit 1
fi
