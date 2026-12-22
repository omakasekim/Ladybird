#!/usr/bin/env bash
# End-to-end test suite for Ladybird (ladybirdd + lb).
# Compatible with bash 3.2 (macOS /bin/bash).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
FIXTURES="$SCRIPT_DIR/fixtures"

# shellcheck source=tests/e2e/lib.sh
. "$SCRIPT_DIR/lib.sh"

PROFILE="debug"
DO_BUILD=1
FILTER=""

usage() {
    cat <<'EOF'
Usage: tests/e2e/run.sh [--release] [--no-build] [-k PATTERN]

Options:
  --release     Build/use target/release binaries instead of target/debug.
  --no-build    Skip cargo build and use existing binaries.
  -k PATTERN    Run only tests whose name contains PATTERN.
  -h, --help    Show this help message.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --release)
            PROFILE="release"
            shift
            ;;
        --no-build)
            DO_BUILD=0
            shift
            ;;
        -k)
            if [ $# -lt 2 ]; then
                printf 'error: -k requires a pattern\n' >&2
                exit 2
            fi
            FILTER="$2"
            shift 2
            ;;
        -k*)
            FILTER="${1#-k}"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'error: unknown argument: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if ! command -v jq >/dev/null 2>&1; then
    printf 'error: jq is required\n' >&2
    exit 1
fi

LB="$REPO_ROOT/target/$PROFILE/lb"
LBD="$REPO_ROOT/target/$PROFILE/ladybirdd"

if [ "$DO_BUILD" -eq 1 ]; then
    printf 'Building lb_server and lb_cli (%s)...\n' "$PROFILE"
    if [ "$PROFILE" = "release" ]; then
        ( cd "$REPO_ROOT" && cargo build --release -p lb_server -p lb_cli )
    else
        ( cd "$REPO_ROOT" && cargo build -p lb_server -p lb_cli )
    fi
fi

if [ ! -x "$LB" ]; then
    printf 'error: lb binary not found or not executable: %s\n' "$LB" >&2
    exit 1
fi
if [ ! -x "$LBD" ]; then
    printf 'error: ladybirdd binary not found or not executable: %s\n' "$LBD" >&2
    exit 1
fi

# Short temp LADYBIRD_HOME so Unix socket path stays well under 100 bytes.
LADYBIRD_HOME="$(mktemp -d /tmp/lbe2e.XXXXXX)"
export LADYBIRD_HOME

E2E_RESULTS_FILE="$LADYBIRD_HOME/.e2e-results"
E2E_PIDS_FILE="$LADYBIRD_HOME/.e2e-pids"
: > "$E2E_RESULTS_FILE"
: > "$E2E_PIDS_FILE"
export E2E_RESULTS_FILE E2E_PIDS_FILE

cleanup() {
    local exit_rc=$?
    set +e

    # Record pid from server.json if still present.
    if [ -f "$LADYBIRD_HOME/server.json" ]; then
        local spid
        spid="$(jq -r '.pid // empty' "$LADYBIRD_HOME/server.json" 2>/dev/null || true)"
        if [ -n "$spid" ]; then
            printf '%s\n' "$spid" >> "$E2E_PIDS_FILE"
        fi
    fi

    # First pass: SIGTERM to all recorded pids.
    if [ -f "$E2E_PIDS_FILE" ]; then
        local unique_pids
        unique_pids="$(sort -u "$E2E_PIDS_FILE" 2>/dev/null || true)"
        local pid
        for pid in $unique_pids; do
            kill_pid_safely "$pid"
        done
        sleep 0.2
        # Second pass: SIGKILL anything still alive.
        for pid in $unique_pids; do
            force_kill_pid_safely "$pid"
        done
    fi

    # Remove only our temp home dir.
    case "$LADYBIRD_HOME" in
        /tmp/lbe2e.*)
            rm -rf "$LADYBIRD_HOME"
            ;;
    esac

    exit "$exit_rc"
}
trap cleanup EXIT

ensure_server() {
    "$LB" server start --port 0 >/dev/null
    local spid
    spid="$(server_pid)"
    if [ -z "$spid" ]; then
        fail "server.json missing pid after start"
        return 1
    fi
    "$LB" server status --json >/dev/null
}

ensure_session() {
    local name="$1"
    local sid
    sid="$("$LB" ls --json | jq -r --arg n "$name" '.sessions[] | select(.name == $n) | .id' | head -n 1)"
    if [ -z "$sid" ]; then
        sid="$("$LB" new "$name" --json | jq -r '.session.id')"
    fi
    printf '%s\n' "$sid"
}

cleanup_session() {
    local sid="$1"
    "$LB" kill-session "$sid" >/dev/null 2>&1 || true
}

close_target() {
    local t="$1"
    "$LB" close "$t" >/dev/null 2>&1 || true
}

# ---------------------------------------------------------------------------
# 1. sessions
# ---------------------------------------------------------------------------
test_sessions() {
    local res sid
    res="$("$LB" new work --json)"
    sid="$(printf '%s' "$res" | jq -r '.session.id // empty')"
    assert_ne "" "$sid" "lb new work returned session id"

    local found
    found="$("$LB" ls --json | jq -r '[.sessions[] | select(.name == "work") | .id] | length')"
    assert_eq "1" "$found" "lb ls --json contains session named work"

    "$LB" rename "$sid" work-renamed >/dev/null
    found="$("$LB" ls --json | jq -r '[.sessions[] | select(.name == "work-renamed") | .id] | length')"
    assert_eq "1" "$found" "renamed session appears as work-renamed"

    "$LB" kill-session "$sid" >/dev/null
    found="$("$LB" ls --json | jq -r --arg id "$sid" '[.sessions[] | select(.id == $id)] | length')"
    assert_eq "0" "$found" "killed session removed from lb ls"
}

# ---------------------------------------------------------------------------
# 2. splits
# ---------------------------------------------------------------------------
test_splits() {
    local res sid p1 p2 p3
    res="$("$LB" new splits-e2e --json)"
    sid="$(printf '%s' "$res" | jq -r '.session.id')"
    p1="$(printf '%s' "$res" | jq -r '.pane.id')"

    p2="$("$LB" split "$p1" -d right --json | jq -r '.pane.id')"
    p3="$("$LB" split "$p1" -d below --json | jq -r '.pane.id')"
    assert_ne "" "$p2" "right split created pane"
    assert_ne "" "$p3" "below split created pane"

    local has_split leaf_count
    has_split="$("$LB" ls --json | jq -r --arg s "$sid" '
        (.sessions[] | select(.id == $s) | .tabs[0].layout | has("split"))
    ')"
    assert_eq "true" "$has_split" "layout has a split node"

    leaf_count="$("$LB" ls --json | jq -r --arg s "$sid" '
        def leaves: if has("pane") then 1 else (.children | map(leaves) | add) end;
        (.sessions[] | select(.id == $s) | .tabs[0].layout | leaves)
    ')"
    assert_eq "3" "$leaf_count" "split layout has 3 panes"

    "$LB" close "$p3" >/dev/null
    "$LB" close "$p2" >/dev/null
    leaf_count="$("$LB" ls --json | jq -r --arg s "$sid" '
        def leaves: if has("pane") then 1 else (.children | map(leaves) | add) end;
        (.sessions[] | select(.id == $s) | .tabs[0].layout | leaves)
    ')"
    assert_eq "1" "$leaf_count" "closing splits leaves 1 pane"

    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 3. run / wait / capture
# ---------------------------------------------------------------------------
test_run_wait_capture() {
    local sid
    sid="$(ensure_session "run-e2e")"

    "$LB" run --session "$sid" --label job -- 'echo hello-e2e; exit 3' >/dev/null
    local rc=0
    set +e
    "$LB" wait job >/dev/null
    rc=$?
    set -e
    assert_eq "3" "$rc" "lb wait job exits 3"

    local cap
    cap="$("$LB" capture job -b)"
    assert_contains "$cap" "hello-e2e" "capture job -b contains hello-e2e"

    rc=0
    set +e
    "$LB" run --session "$sid" --wait --label j2 -- 'true' >/dev/null
    rc=$?
    set -e
    assert_eq "0" "$rc" "lb run --wait true exits 0"

    "$LB" run --session "$sid" --label sleeper -- 'sleep 30' >/dev/null
    rc=0
    set +e
    "$LB" wait --timeout 0.5 sleeper >/dev/null
    rc=$?
    set -e
    assert_eq "124" "$rc" "lb wait --timeout 0.5 exits 124"

    close_target sleeper
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 4. send
# ---------------------------------------------------------------------------
test_send() {
    local sid
    sid="$(ensure_session "send-e2e")"

    "$LB" run --session "$sid" --label echoer -- "bash -c 'IFS= read -r l; echo got:\$l; sleep 5'" >/dev/null
    "$LB" send echoer 'ping\n' >/dev/null

    if retry_until 5 capture_contains echoer "got:ping"; then
        ok "capture echoer contains got:ping"
    else
        fail "capture echoer never contained got:ping"
    fi

    close_target echoer
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 5. labels
# ---------------------------------------------------------------------------
test_labels() {
    local sid p1
    sid="$(ensure_session "label-e2e")"
    p1="$("$LB" run --session "$sid" --json -- 'echo labeled-e2e; sleep 10' | jq -r '.pane.id')"

    "$LB" label "$p1" mylabel >/dev/null
    local lbl
    lbl="$(pane_json "$p1" | jq -r '.label // empty')"
    assert_eq "mylabel" "$lbl" "pane label set to mylabel"

    if retry_until 5 capture_contains mylabel "labeled-e2e"; then
        ok "targeting by label works (capture mylabel)"
    else
        fail "capture by label mylabel failed"
    fi

    "$LB" label "$p1" >/dev/null
    lbl="$(pane_json "$p1" | jq -r 'if .label == null then "null" else .label end')"
    assert_eq "null" "$lbl" "pane label cleared"

    local rc=0
    set +e
    "$LB" capture mylabel >/dev/null 2>&1
    rc=$?
    set -e
    assert_ne "0" "$rc" "cleared label no longer resolves"

    close_target "$p1"
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 6. status protocol (OSC 7711)
# ---------------------------------------------------------------------------
test_status_protocol() {
    local sid
    sid="$(ensure_session "status-e2e")"

    "$LB" run --session "$sid" --label st -- "printf '\\033]7711;status=waiting;reason=need-input\\007'; sleep 5" >/dev/null

    _st_waiting() {
        local pj
        pj="$(pane_json st)"
        [ -n "$pj" ] || return 1
        printf '%s' "$pj" | jq -e '
            .status.state == "waiting"
            and .status.reason == "need-input"
            and .status.source == "protocol"
        ' >/dev/null 2>&1
    }

    if retry_until 5 _st_waiting; then
        ok "OSC 7711 set state=waiting reason=need-input source=protocol"
    else
        fail "OSC 7711 status did not match (got: $(pane_json st | jq -c '.status // null'))"
    fi

    "$LB" status st working --reason x >/dev/null

    _st_working() {
        local pj
        pj="$(pane_json st)"
        [ -n "$pj" ] || return 1
        printf '%s' "$pj" | jq -e '
            .status.state == "working"
            and .status.reason == "x"
        ' >/dev/null 2>&1
    }

    if retry_until 3 _st_working; then
        ok "lb status set state=working reason=x"
    else
        fail "lb status did not update pane (got: $(pane_json st | jq -c '.status // null'))"
    fi

    close_target st
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 7. notify
# ---------------------------------------------------------------------------
test_notify() {
    local evfile="$LADYBIRD_HOME/notify-events.jsonl"
    : > "$evfile"

    "$LB" events --kind notify --json > "$evfile" 2>/dev/null &
    local evpid=$!
    track_pid "$evpid"

    sleep 0.2
    "$LB" notify "T" "B" >/dev/null

    _has_notify() {
        [ -s "$evfile" ] || return 1
        jq -s -e 'any(.event == "notify" and .data.title == "T" and .data.body == "B")' "$evfile" >/dev/null 2>&1
    }

    if retry_until 5 _has_notify; then
        ok "notify event received via lb events"
    else
        fail "notify event not found in $evfile"
    fi

    kill_pid_safely "$evpid"
    wait "$evpid" 2>/dev/null || true
}

# ---------------------------------------------------------------------------
# 8. upload (1 MB + 9 MB chunked)
# ---------------------------------------------------------------------------
_check_upload() {
    local size="$1"
    local tag="$2"
    local src="$LADYBIRD_HOME/upload-${tag}.bin"
    head -c "$size" /dev/urandom > "$src"

    local stored
    stored="$("$LB" upload "$src")"
    case "$stored" in
        "$LADYBIRD_HOME/uploads/"*|"/private$LADYBIRD_HOME/uploads/"*)
            ok "upload $tag path under \$LADYBIRD_HOME/uploads"
            ;;
        *)
            fail "upload $tag path unexpected: '$stored'"
            rm -f "$src"
            return
            ;;
    esac

    if [ -f "$stored" ] && cmp -s "$src" "$stored"; then
        ok "upload $tag bytes match source"
    else
        fail "upload $tag bytes differ or file missing: '$stored'"
    fi
    rm -f "$src"
}

test_upload() {
    _check_upload 1048576 "1m"
    _check_upload 9437184 "9m"
}

# ---------------------------------------------------------------------------
# 9. blocks (OSC 133 shell integration, zsh + bash)
# ---------------------------------------------------------------------------
_check_blocks_shell() {
    local sid="$1"
    local lbl="$2"
    local shell_cmd="$3"

    "$LB" run --session "$sid" --label "$lbl" -- "$shell_cmd" -i >/dev/null
    sleep 0.6

    "$LB" send "$lbl" 'echo block-one\n' >/dev/null
    sleep 0.3
    "$LB" send "$lbl" 'false\n' >/dev/null

    _blocks_ready() {
        local bjson
        bjson="$("$LB" blocks "$lbl" --json 2>/dev/null || true)"
        [ -n "$bjson" ] || return 1
        printf '%s' "$bjson" | jq -e '
            (.blocks | type == "array")
            and ([.blocks[] | select(.exit_code != null)] | length >= 2)
            and ([.blocks[] | select(.exit_code != null)] | last | .exit_code == 1)
        ' >/dev/null 2>&1
    }

    if retry_until 8 _blocks_ready; then
        ok "$lbl ($shell_cmd) has >=2 finished blocks, the last with exit_code=1"
    else
        fail "$lbl ($shell_cmd) blocks check failed (got: $("$LB" blocks "$lbl" --json 2>/dev/null || true))"
    fi

    local last_out
    last_out="$("$LB" capture "$lbl" --last-block 2>/dev/null || true)"
    local trimmed
    trimmed="$(printf '%s' "$last_out" | tr -d '[:space:]')"
    if [ -z "$trimmed" ]; then
        ok "$lbl --last-block is empty after false"
    else
        assert_not_contains "$last_out" "block-one" "$lbl --last-block excludes prior block output"
    fi

    local before_count
    before_count="$("$LB" blocks "$lbl" --json 2>/dev/null | jq -r '.blocks | length // 0' || echo 0)"
    "$LB" send "$lbl" --raw --enter 'printf "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"' >/dev/null

    _diff_ready() {
        local count
        count="$("$LB" blocks "$lbl" --json 2>/dev/null | jq -r '.blocks | length // 0' || echo 0)"
        [ "$count" -gt "$before_count" ] || return 1
        local dout
        dout="$("$LB" diff "$lbl" 2>/dev/null || true)"
        case "$dout" in
            "diff --git"*) return 0 ;;
            *) return 1 ;;
        esac
    }

    if retry_until 8 _diff_ready; then
        local diff_out
        diff_out="$("$LB" diff "$lbl")"
        assert_starts_with "$diff_out" "diff --git" "$lbl lb diff starts with diff --git"
    else
        fail "$lbl lb diff did not start with diff --git"
    fi

    close_target "$lbl"
}

test_blocks() {
    local sid
    sid="$(ensure_session "blocks-e2e")"
    _check_blocks_shell "$sid" "sh1" "zsh"
    _check_blocks_shell "$sid" "sh2" "bash"
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 10. big paste (50 MB with NUL bytes)
# ---------------------------------------------------------------------------
test_big_paste() {
    local sid spid
    sid="$(ensure_session "paste-e2e")"
    spid="$(server_pid)"

    local size=52428800
    local pin="$LADYBIRD_HOME/paste.in"
    local pout="$LADYBIRD_HOME/paste.out"
    local pready="$LADYBIRD_HOME/paste.ready"
    rm -f "$pout" "$pready"

    head -c "$size" /dev/urandom > "$pin"

    "$LB" run --session "$sid" --label paster -- "stty raw -echo; : > '$pready'; head -c $size > '$pout'" >/dev/null
    if ! retry_until 5 test -f "$pready"; then
        fail "paster pane did not become ready"
        rm -f "$pin" "$pout" "$pready"
        cleanup_session "$sid"
        return
    fi

    local rss_before
    rss_before="$(rss_kb "$spid")"
    info "server RSS before 50 MB paste: ${rss_before} KiB ($(kb_to_mb "$rss_before") MiB)"

    "$LB" send paster - < "$pin" >/dev/null

    _paste_done() {
        local cur
        cur="$(file_size "$pout")"
        [ "$cur" -ge "$size" ]
    }

    if retry_until 60 _paste_done; then
        ok "paste output reached 50 MB"
    else
        fail "paste output only reached $(file_size "$pout") / $size bytes"
    fi

    "$LB" wait --timeout 5 paster >/dev/null 2>&1 || true

    local rss_after
    rss_after="$(rss_kb "$spid")"
    info "server RSS after 50 MB paste: ${rss_after} KiB ($(kb_to_mb "$rss_after") MiB)"

    local out_size
    out_size="$(file_size "$pout")"
    assert_eq "$size" "$out_size" "paste output byte size matches 50 MB"

    if cmp -s "$pin" "$pout"; then
        ok "paste output is byte-identical to input"
    else
        fail "paste output bytes do not match input"
    fi

    rm -f "$pin" "$pout" "$pready"
    close_target paster
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 11. huge output (200 MB random, RSS < 512 MB)
# ---------------------------------------------------------------------------
test_huge_output() {
    local sid spid
    sid="$(ensure_session "flood-e2e")"
    spid="$(server_pid)"

    local max_limit_kb=524288
    local rss_start
    rss_start="$(rss_kb "$spid")"
    local max_rss="$rss_start"

    "$LB" run --session "$sid" --label flood -- 'head -c 209715200 /dev/urandom' >/dev/null

    "$LB" wait flood --timeout 120 >/dev/null 2>&1 &
    local wpid=$!
    track_pid "$wpid"

    while kill -0 "$wpid" 2>/dev/null; do
        local cur
        cur="$(rss_kb "$spid")"
        if [ "$cur" -gt "$max_rss" ]; then
            max_rss="$cur"
        fi
        sleep 0.5
    done

    local wrc=0
    set +e
    wait "$wpid"
    wrc=$?
    set -e

    local rss_end
    rss_end="$(rss_kb "$spid")"
    if [ "$rss_end" -gt "$max_rss" ]; then
        max_rss="$rss_end"
    fi

    info "RSS start=${rss_start} KiB ($(kb_to_mb "$rss_start") MiB), max=${max_rss} KiB ($(kb_to_mb "$max_rss") MiB), end=${rss_end} KiB ($(kb_to_mb "$rss_end") MiB)"
    assert_eq "0" "$wrc" "flood pane exited 0 within 120 s"

    if [ "$max_rss" -lt "$max_limit_kb" ]; then
        ok "max server RSS < 512 MiB (${max_rss} KiB)"
    else
        fail "max server RSS >= 512 MiB (${max_rss} KiB)"
    fi

    close_target flood
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 12. restart / restore
# ---------------------------------------------------------------------------
_state_snapshot() {
    "$LB" ls --json 2>/dev/null | jq -c '
        def shape:
            if has("pane") then "pane"
            else { split: .split, children: (.children | map(shape)) }
            end;
        {
            sessions: (.sessions | map(.name) | sort),
            tab_count: (.sessions | map(.tabs | length) | add // 0),
            labels: (.panes | to_entries | map(.value.label) | map(select(. != null)) | sort),
            layouts: (.sessions | sort_by(.name) | map({ name: .name, layouts: (.tabs | map(.layout | shape)) }))
        }
    '
}

test_restart_restore() {
    local res sid p1
    res="$("$LB" new restore-e2e --json)"
    sid="$(printf '%s' "$res" | jq -r '.session.id')"
    p1="$(printf '%s' "$res" | jq -r '.pane.id')"

    "$LB" label "$p1" restore-a >/dev/null
    "$LB" split "$p1" -d right --label restore-b >/dev/null
    "$LB" send restore-a 'echo persist-me\n' >/dev/null

    if ! retry_until 5 capture_contains restore-a "persist-me"; then
        fail "restore-a did not echo persist-me before restart"
        cleanup_session "$sid"
        return
    fi

    sleep 0.6
    local snap_before
    snap_before="$(_state_snapshot)"

    "$LB" kill-server >/dev/null
    ensure_server

    _state_matches() {
        local snap_after
        snap_after="$(_state_snapshot)"
        [ "$snap_after" = "$snap_before" ]
    }

    if retry_until 10 _state_matches; then
        ok "state snapshot matches after restart"
    else
        fail "state mismatch after restart (before=$snap_before, after=$(_state_snapshot))"
    fi

    if retry_until 10 capture_contains restore-a "persist-me"; then
        ok "scrollback contains persist-me after restart"
    else
        fail "scrollback missing persist-me after restart"
    fi

    cleanup_session "restore-e2e"
}

# ---------------------------------------------------------------------------
# 13. kill -9 restore with fake agents
# ---------------------------------------------------------------------------
test_kill9_restore() {
    local agent_script="$FIXTURES/fake-agent.sh"
    local res sid p1 p2
    res="$("$LB" new kill9-e2e --json -- "$agent_script" agent1)"
    sid="$(printf '%s' "$res" | jq -r '.session.id')"
    p1="$(printf '%s' "$res" | jq -r '.pane.id')"
    "$LB" label "$p1" agent1 >/dev/null
    p2="$("$LB" split "$p1" -d right --label agent2 -- "$agent_script" agent2 | awk '{print $1}')"

    # Track child agent pids so cleanup guarantees zero orphans.
    local apid1 apid2
    apid1="$(pane_json agent1 | jq -r '.pid // empty')"
    apid2="$(pane_json agent2 | jq -r '.pid // empty')"
    [ -n "$apid1" ] && track_pid "$apid1"
    [ -n "$apid2" ] && track_pid "$apid2"

    if retry_until 5 capture_contains agent1 "tick agent1 2" && retry_until 5 capture_contains agent2 "tick agent2 2"; then
        ok "both fake agents running and ticking"
    else
        fail "fake agents did not emit expected ticks before kill -9"
    fi

    # Allow debounced state (500ms) and scrollback (2s) flushes to hit disk.
    sleep 2.6

    local layout_before
    layout_before="$(session_layout_shape "kill9-e2e")"

    local old_pid
    old_pid="$(server_pid)"
    kill -9 "$old_pid"

    _pid_dead() {
        ! kill -0 "$old_pid" 2>/dev/null
    }
    if retry_until 5 _pid_dead; then
        ok "server pid $old_pid killed with SIGKILL"
    else
        fail "server pid $old_pid still alive after SIGKILL"
    fi

    ensure_server

    _agents_restored() {
        local j1 j2 lcur
        j1="$(pane_json agent1)"
        j2="$(pane_json agent2)"
        [ -n "$j1" ] && [ -n "$j2" ] || return 1
        local np1 np2
        np1="$(printf '%s' "$j1" | jq -r '.pid // empty')"
        np2="$(printf '%s' "$j2" | jq -r '.pid // empty')"
        [ -n "$np1" ] && [ -n "$np2" ] || return 1
        lcur="$(session_layout_shape "kill9-e2e")"
        [ "$lcur" = "$layout_before" ]
    }

    if retry_until 10 _agents_restored; then
        ok "both agents restored with same layout and non-null pids"
    else
        fail "agents not restored properly (layout_before=$layout_before, layout_after=$(session_layout_shape "kill9-e2e"))"
    fi

    # Track restarted child pids too.
    local rp1 rp2
    rp1="$(pane_json agent1 | jq -r '.pid // empty')"
    rp2="$(pane_json agent2 | jq -r '.pid // empty')"
    [ -n "$rp1" ] && track_pid "$rp1"
    [ -n "$rp2" ] && track_pid "$rp2"

    local b1 b2
    b1="$("$LB" capture agent1 -b 2>/dev/null || true)"
    b2="$("$LB" capture agent2 -b 2>/dev/null || true)"

    _output_growing() {
        local c1 c2
        c1="$("$LB" capture agent1 -b 2>/dev/null || true)"
        c2="$("$LB" capture agent2 -b 2>/dev/null || true)"
        [ "$c1" != "$b1" ] && [ "$c2" != "$b2" ]
    }

    if retry_until 5 _output_growing; then
        ok "both restored agents produce growing output"
    else
        fail "restored agents output did not grow"
    fi

    cleanup_session "kill9-e2e"
}

# ---------------------------------------------------------------------------
# 14. lua (init.lua action + lb do script)
# ---------------------------------------------------------------------------
test_lua() {
    cp "$FIXTURES/init.lua" "$LADYBIRD_HOME/init.lua"
    if "$LB" reload >/dev/null; then
        ok "lb reload loaded init.lua"
    else
        fail "lb reload failed"
    fi

    local res
    res="$("$LB" call action.run '{"name":"e2e.hello","context":{}}')"
    if printf '%s' "$res" | jq -e '(.result == "ok") or (. == "ok") or (.result.result == "ok")' >/dev/null 2>&1; then
        ok "action.run e2e.hello returned ok"
    else
        fail "action.run e2e.hello unexpected response: $res"
    fi

    local dout
    dout="$("$LB" do "$FIXTURES/script.lua")"
    assert_eq "42" "$dout" "lb do script.lua returned 42"
}

# ---------------------------------------------------------------------------
# 16. attach (raw TTY passthrough through script(1)'s pty, detach with ctrl+\)
# ---------------------------------------------------------------------------
test_attach() {
    local sid out
    sid="$(ensure_session "attach-e2e")"
    "$LB" run --session "$sid" --label att -- /bin/zsh -f >/dev/null
    sleep 0.5
    out="$LADYBIRD_HOME/attach.out"
    ( sleep 1; printf 'echo attach-$((40+2))\r'; sleep 1; printf '\034' ) \
        | script -q /dev/null "$LB" attach att > "$out" 2>&1 || true
    assert_contains "$(cat "$out")" "attach-42" "attached terminal shows the command output"
    assert_contains "$(cat "$out")" "[detached from" "ctrl+\\ detaches"
    if retry_until 3 capture_contains att "attach-42"; then
        ok "input typed through attach reached the pane"
    else
        fail "pane never showed attach-42"
    fi
    close_target att
    cleanup_session "$sid"
}

# ---------------------------------------------------------------------------
# 17. remote: the same commands over WebSocket with a token
# ---------------------------------------------------------------------------
test_remote() {
    local port token url rc out
    port="$(jq -r '.port' "$LADYBIRD_HOME/server.json")"
    token="$(jq -r '.token' "$LADYBIRD_HOME/server.json")"
    url="ws://127.0.0.1:$port"
    rc=0
    "$LB" --server "$url" --token wrong ls >/dev/null 2>&1 || rc=$?
    assert_eq "1" "$rc" "wrong token is refused"
    "$LB" --server "$url" --token "$token" run --label remote1 -- 'echo remote-ok' >/dev/null
    rc=0
    LADYBIRD_TOKEN="$token" "$LB" --server "$url" wait remote1 >/dev/null || rc=$?
    assert_eq "0" "$rc" "remote wait returns the exit code"
    out="$(LADYBIRD_TOKEN="$token" "$LB" --server "$url" capture remote1 -b)"
    assert_contains "$out" "remote-ok" "remote capture"
    close_target remote1
}

# ---------------------------------------------------------------------------
# 15. kill-server
# ---------------------------------------------------------------------------
test_kill_server() {
    "$LB" kill-server >/dev/null
    local rc=0
    set +e
    "$LB" server status >/dev/null 2>&1
    rc=$?
    set -e
    assert_eq "3" "$rc" "lb server status exits 3 after kill-server"
}

# ---------------------------------------------------------------------------
# Main runner
# ---------------------------------------------------------------------------
printf 'LADYBIRD_HOME=%s\n' "$LADYBIRD_HOME"
printf 'Starting server...\n'
if ! ensure_server; then
    printf 'error: failed to start ladybirdd; see %s/server.log\n' "$LADYBIRD_HOME" >&2
    if [ -f "$LADYBIRD_HOME/server.log" ]; then
        tail -n 40 "$LADYBIRD_HOME/server.log" >&2 || true
    fi
    exit 1
fi

TESTS="
sessions:test_sessions
splits:test_splits
run_wait_capture:test_run_wait_capture
send:test_send
labels:test_labels
status_protocol:test_status_protocol
notify:test_notify
upload:test_upload
blocks:test_blocks
big_paste:test_big_paste
huge_output:test_huge_output
restart_restore:test_restart_restore
kill9_restore:test_kill9_restore
lua:test_lua
attach:test_attach
remote:test_remote
kill_server:test_kill_server
"

for entry in $TESTS; do
    name="${entry%%:*}"
    fn="${entry#*:}"
    if [ -n "$FILTER" ]; then
        case "$name" in
            *"$FILTER"*) ;;
            *) continue ;;
        esac
    fi
    run_test "$name" "$fn"
done

t_summary
