#!/usr/bin/env bash
# Shared test helpers for Ladybird end-to-end tests.
# Compatible with bash 3.2 (macOS /bin/bash).

E2E_RESULTS_FILE="${E2E_RESULTS_FILE:-}"
E2E_PIDS_FILE="${E2E_PIDS_FILE:-}"
E2E_CUR_NAME=""
E2E_MEM_PASS=0
E2E_MEM_FAIL=0

_e2e_record() {
    local kind="$1"
    local name="$2"
    local msg="$3"
    if [ -n "$E2E_RESULTS_FILE" ]; then
        printf '%s\t%s\t%s\n' "$kind" "$name" "$msg" >> "$E2E_RESULTS_FILE"
    fi
    if [ "$kind" = "OK" ]; then
        E2E_MEM_PASS=$((E2E_MEM_PASS + 1))
    elif [ "$kind" = "FAIL" ]; then
        E2E_MEM_FAIL=$((E2E_MEM_FAIL + 1))
    fi
}

t_start() {
    E2E_CUR_NAME="$1"
    printf '=== %s ===\n' "$E2E_CUR_NAME"
}

ok() {
    local msg="${1:-ok}"
    _e2e_record "OK" "$E2E_CUR_NAME" "$msg"
    printf '  [ok] %s\n' "$msg"
}

fail() {
    local msg="${1:-failed}"
    _e2e_record "FAIL" "$E2E_CUR_NAME" "$msg"
    printf '  [FAIL] %s\n' "$msg" >&2
}

info() {
    printf '  [info] %s\n' "$*"
}

assert_eq() {
    local expected="$1"
    local actual="$2"
    local msg="${3:-assert_eq}"
    if [ "$expected" = "$actual" ]; then
        ok "$msg"
    else
        fail "$msg (expected='$expected', actual='$actual')"
    fi
}

assert_ne() {
    local unexpected="$1"
    local actual="$2"
    local msg="${3:-assert_ne}"
    if [ "$unexpected" != "$actual" ]; then
        ok "$msg"
    else
        fail "$msg (did not expect='$unexpected')"
    fi
}

assert_contains() {
    local haystack="$1"
    local needle="$2"
    local msg="${3:-assert_contains}"
    case "$haystack" in
        *"$needle"*)
            ok "$msg"
            ;;
        *)
            fail "$msg (missing '$needle')"
            ;;
    esac
}

assert_not_contains() {
    local haystack="$1"
    local needle="$2"
    local msg="${3:-assert_not_contains}"
    case "$haystack" in
        *"$needle"*)
            fail "$msg (unexpectedly contained '$needle')"
            ;;
        *)
            ok "$msg"
            ;;
    esac
}

assert_starts_with() {
    local haystack="$1"
    local prefix="$2"
    local msg="${3:-assert_starts_with}"
    case "$haystack" in
        "$prefix"*)
            ok "$msg"
            ;;
        *)
            fail "$msg (expected prefix '$prefix')"
            ;;
    esac
}

# Returns wall-clock milliseconds as an integer (macOS/Linux portable).
now_ms() {
    if command -v perl >/dev/null 2>&1; then
        perl -MTime::HiRes=time -e 'printf "%d\n", time * 1000'
    else
        printf '%s000\n' "$(date +%s)"
    fi
}

# Poll command until it exits 0 or timeout_s elapses (50ms steps).
# Usage: retry_until <timeout_s> <cmd> [args...]
retry_until() {
    local timeout_s="$1"
    shift
    local timeout_ms
    if command -v perl >/dev/null 2>&1; then
        timeout_ms="$(perl -e 'printf "%d\n", $ARGV[0] * 1000' "$timeout_s")"
    else
        timeout_ms="$(awk -v t="$timeout_s" 'BEGIN { printf "%d\n", t * 1000 }')"
    fi
    local start_ms
    start_ms="$(now_ms)"
    local deadline_ms=$((start_ms + timeout_ms))

    while true; do
        if "$@"; then
            return 0
        fi
        local cur_ms
        cur_ms="$(now_ms)"
        if [ "$cur_ms" -ge "$deadline_ms" ]; then
            return 1
        fi
        sleep 0.05
    done
}

# Run a single test function inside a subshell with errexit enabled safely in bash 3.2.
run_test() {
    local name="$1"
    local fn="$2"
    t_start "$name"
    local before_fails=0
    if [ -n "$E2E_RESULTS_FILE" ] && [ -f "$E2E_RESULTS_FILE" ]; then
        before_fails="$(awk -F'\t' -v n="$name" '$1=="FAIL" && $2==n { c++ } END { print c+0 }' "$E2E_RESULTS_FILE")"
    fi

    local rc=0
    set +e
    ( set -euo pipefail; E2E_CUR_NAME="$name"; "$fn" )
    rc=$?
    set -e

    local after_fails=0
    if [ -n "$E2E_RESULTS_FILE" ] && [ -f "$E2E_RESULTS_FILE" ]; then
        after_fails="$(awk -F'\t' -v n="$name" '$1=="FAIL" && $2==n { c++ } END { print c+0 }' "$E2E_RESULTS_FILE")"
    fi

    if [ "$rc" -ne 0 ] && [ "$after_fails" -eq "$before_fails" ]; then
        fail "$name aborted with exit status $rc"
    fi

    if [ "$after_fails" -gt "$before_fails" ] || [ "$rc" -ne 0 ]; then
        _e2e_record "TEST_FAIL" "$name" "failed"
    else
        _e2e_record "TEST_PASS" "$name" "passed"
    fi
}

t_summary() {
    local ok_count=0
    local fail_count=0
    local test_pass=0
    local test_fail=0
    local failed_tests=""

    if [ -n "$E2E_RESULTS_FILE" ] && [ -f "$E2E_RESULTS_FILE" ]; then
        ok_count="$(awk -F'\t' '$1=="OK" { c++ } END { print c+0 }' "$E2E_RESULTS_FILE")"
        fail_count="$(awk -F'\t' '$1=="FAIL" { c++ } END { print c+0 }' "$E2E_RESULTS_FILE")"
        test_pass="$(awk -F'\t' '$1=="TEST_PASS" { c++ } END { print c+0 }' "$E2E_RESULTS_FILE")"
        test_fail="$(awk -F'\t' '$1=="TEST_FAIL" { c++ } END { print c+0 }' "$E2E_RESULTS_FILE")"
        failed_tests="$(awk -F'\t' '$1=="TEST_FAIL" { print $2 }' "$E2E_RESULTS_FILE" | tr '\n' ' ')"
    else
        ok_count="$E2E_MEM_PASS"
        fail_count="$E2E_MEM_FAIL"
    fi

    printf '\n=== summary ===\n'
    printf 'tests: %d passed, %d failed\n' "$test_pass" "$test_fail"
    printf 'checks: %d ok, %d failed\n' "$ok_count" "$fail_count"
    if [ -n "$failed_tests" ]; then
        printf 'failed tests: %s\n' "$failed_tests"
    fi

    if [ "$fail_count" -gt 0 ] || [ "$test_fail" -gt 0 ]; then
        return 1
    fi
    return 0
}

track_pid() {
    local pid="$1"
    case "$pid" in
        ''|*[!0-9]*)
            return 0
            ;;
    esac
    if [ -n "$E2E_PIDS_FILE" ]; then
        printf '%s\n' "$pid" >> "$E2E_PIDS_FILE"
    fi
}

server_pid() {
    local sf="${LADYBIRD_HOME}/server.json"
    if [ ! -f "$sf" ]; then
        return 1
    fi
    local pid
    pid="$(jq -r '.pid // empty' "$sf" 2>/dev/null || true)"
    case "$pid" in
        ''|*[!0-9]*)
            return 1
            ;;
    esac
    track_pid "$pid"
    printf '%s\n' "$pid"
}

rss_kb() {
    local pid="$1"
    local val
    val="$(ps -o rss= -p "$pid" 2>/dev/null | tr -d ' ' || true)"
    case "$val" in
        ''|*[!0-9]*)
            printf '0\n'
            ;;
        *)
            printf '%s\n' "$val"
            ;;
    esac
}

file_size() {
    local path="$1"
    if [ ! -e "$path" ]; then
        printf '0\n'
        return 0
    fi
    stat -f%z "$path" 2>/dev/null || stat -c%s "$path" 2>/dev/null || printf '0\n'
}

capture_contains() {
    local target="$1"
    local needle="$2"
    local out
    out="$("$LB" capture "$target" -b 2>/dev/null || true)"
    case "$out" in
        *"$needle"*)
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

# Print pane JSON object for a target id or label from state.get.
pane_json() {
    local target="$1"
    "$LB" ls --json 2>/dev/null | jq -c --arg t "$target" '
        .panes[$t] // (.panes | to_entries | map(.value) | map(select(.label == $t)) | .[0]) // empty
    '
}

# Normalized layout shape for a session id or name (replaces pane ids with "pane").
session_layout_shape() {
    local session="$1"
    "$LB" ls --json 2>/dev/null | jq -c --arg s "$session" '
        def shape:
            if has("pane") then "pane"
            else { split: .split, children: (.children | map(shape)) }
            end;
        (.sessions | map(select(.id == $s or .name == $s)) | .[0].tabs // [])
        | map(.layout | shape)
    '
}

# Kill a PID if still alive, never killing ourselves.
kill_pid_safely() {
    local pid="$1"
    case "$pid" in
        ''|*[!0-9]*)
            return 0
            ;;
    esac
    if [ "$pid" = "$$" ]; then
        return 0
    fi
    if kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || true
    fi
}

force_kill_pid_safely() {
    local pid="$1"
    case "$pid" in
        ''|*[!0-9]*)
            return 0
            ;;
    esac
    if [ "$pid" = "$$" ]; then
        return 0
    fi
    if kill -0 "$pid" 2>/dev/null; then
        kill -KILL "$pid" 2>/dev/null || true
    fi
}

kb_to_mb() {
    awk -v kb="$1" 'BEGIN { printf "%.1f", kb / 1024.0 }'
}
