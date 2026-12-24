#!/usr/bin/env bash
# Runs inside the ladybird-live container (see run.sh): Xvfb :99, then one scenario that
# drives the real GUI with xdotool and saves frames to /out/<scenario>-NN-<name>.png.
# The scenario `wayland` has a compositor and devices of its own.
#
#   inside.sh SCENARIO      (see run.sh)
#
# /opt/ladybird/bin holds ladybird, ladybirdd and lb (bind-mounted read-only).
set -uo pipefail
scenario=${1:-all}
out=/out
mkdir -p "$out"
export PATH=/opt/ladybird/bin:$PATH DISPLAY=:99 SHELL=/bin/bash
export LADYBIRD_NO_OSASCRIPT=1 LADYBIRD_NO_NOTIFY=1 XDG_RUNTIME_DIR=/tmp/xdg
mkdir -p "$XDG_RUNTIME_DIR" && chmod 700 "$XDG_RUNTIME_DIR"
fixtures=/live/fixtures

log() { printf '[live] %s\n' "$*"; }
fail=0
check() { # check NAME CMD...: record a pass/fail line in /out/results.txt
    local name=$1; shift
    if "$@"; then echo "PASS $scenario $name" | tee -a "$out/results.txt"
    else echo "FAIL $scenario $name" | tee -a "$out/results.txt"; fail=1; fi
}
touch "$out/results.txt" || { echo "cannot write to $out" >&2; exit 1; }

# ---- display, session bus, accessibility bus ---------------------------------------------
Xvfb :99 -screen 0 1280x800x24 -nolisten tcp -dpi 96 >/tmp/xvfb.log 2>&1 &
for _ in $(seq 100); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
xdpyinfo >/dev/null 2>&1 || { cat /tmp/xvfb.log; exit 1; }
xsetroot -solid '#303030'
eval "$(dbus-launch --sh-syntax)"
export DBUS_SESSION_BUS_ADDRESS
/usr/libexec/at-spi-bus-launcher --launch-immediately >/tmp/atspi.log 2>&1 &

# ---- helpers -----------------------------------------------------------------------------
n=0
shot() { # shot NAME: full-screen frame
    n=$((n + 1))
    local f
    f=$(printf '%s/%s-%02d-%s.png' "$out" "$scenario" "$n" "$1")
    sleep "${SETTLE:-0.6}"
    import -window root "$f" && log "frame $f"
}
key() { xdotool key --clearmodifiers --delay 60 "$@"; }
typ() { xdotool type --clearmodifiers --delay 25 -- "$1"; }
line() { typ "$1"; key Return; }

H=
W=
start_gui() { # start_gui [ENV=VAL ...]: fresh LADYBIRD_HOME, wait for the window
    H=$(mktemp -d /tmp/lbhome.XXXX)
    export LADYBIRD_HOME=$H
    if [ -n "${INIT_LUA:-}" ]; then printf '%s\n' "$INIT_LUA" >"$H/init.lua"; fi
    env "$@" ladybird >"$out/$scenario-ladybird.log" 2>&1 &
    GUI_PID=$!
    W=$(timeout 30 xdotool search --sync --onlyvisible --class dev.ladybird.Ladybird | head -1)
    if [ -z "$W" ]; then
        check window_appears false
        tail -n 20 "$out/$scenario-ladybird.log"
        return 1
    fi
    xdotool windowmove "$W" 0 0 windowsize "$W" 1280 800 windowfocus --sync "$W" 2>/dev/null
    for _ in $(seq 100); do lb ls >/dev/null 2>&1 && break; sleep 0.1; done
    sleep 1.5
}
stop_gui() {
    kill "$GUI_PID" 2>/dev/null; wait "$GUI_PID" 2>/dev/null
    lb kill-server >/dev/null 2>&1
    sleep 0.3
}
focus() { xdotool windowfocus --sync "$W" 2>/dev/null; xdotool mousemove 600 790; }

# A prompt with no user or host data. The default login shell keeps Ladybird's shell
# integration (OSC 133 blocks feed the history picker).
cat >>"$HOME/.bashrc" <<'RC'
PS1='\[\e[32m\]demo\[\e[0m\] \[\e[34m\]\w\[\e[0m\] $ '
RC
INIT_LUA=

# ---- scenarios ---------------------------------------------------------------------------
sc_smoke() {
    start_gui || return 1
    check window_visible test -n "$W"
    check window_class sh -c "xprop -id $W WM_CLASS | grep -q dev.ladybird.Ladybird"
    check map_state sh -c "xwininfo -id $W | grep -q IsViewable"
    focus; line 'echo hello from linux; uname -sm'
    shot first-window
    stop_gui
}

sc_backends() {
    # vulkan / gl force a backend; novulkan hides the Vulkan ICDs so the default order
    # (Vulkan first) has to fall back to GL through EGL.
    local b env want
    for b in vulkan gl novulkan; do
        case $b in
            vulkan) env=(WGPU_BACKEND=vulkan); want=Vulkan ;;
            gl) env=(WGPU_BACKEND=gl); want=Gl ;;
            novulkan) env=(VK_ICD_FILENAMES=/nonexistent.json VK_DRIVER_FILES=/nonexistent.json); want=Gl ;;
        esac
        start_gui LADYBIRD_TRACE=1 "${env[@]}" || { check "window_$b" false; continue; }
        focus; line "echo backend=$b"
        shot "backend-$b"
        cp "$out/$scenario-ladybird.log" "$out/$scenario-$b.log"
        check "window_$b" sh -c "xwininfo -id $W | grep -q IsViewable"
        check "adapter_$b=$want" grep -q "gpu.adapter $want" "$out/$scenario-$b.log"
        check "no_panic_$b" sh -c "! grep -qi panick $out/$scenario-$b.log"
        stop_gui
    done
}

sc_text() {
    start_gui || return 1
    focus
    line 'clear; cat /live/fixtures/text.txt'
    shot text-emoji-cjk
    for _ in 1 2 3 4 5 6 7 8; do key ctrl+shift+equal; done
    sleep 0.5
    shot text-large
    key ctrl+shift+0
    line 'clear; python3 /live/fixtures/kitty.py /tmp/img.png; echo; img2sixel -w 200 /tmp/img.png; echo sixel done'
    shot images
    stop_gui
}

# Bidi and Arabic joining (docs/bidi.md): implicit mode, explicit mode (CSI 8 l),
# an RTL paragraph (SCP) with mirrored box drawing. The image has DejaVu only.
sc_bidi() {
    start_gui || return 1
    focus
    line 'clear; cat /live/fixtures/bidi.txt'
    sleep 1
    shot bidi-implicit
    # RTL paragraph (SCP 2) with mirrored box drawing (DECSET 2500): every row right-aligned.
    line "printf '\\033[2 k\\033[?2500h\\342\\224\\214\\342\\224\\200 \\327\\251\\327\\234\\327\\225\\327\\235 rtl\\n'"
    sleep 1
    shot bidi-rtl-paragraph
    # Explicit mode: the program sends visual order (here jim beh alef reads 'abj').
    line "clear; printf '\\033[0 k\\033[?2500l\\033[8lexplicit: \\330\\254\\330\\250\\330\\247\\n'"
    sleep 1
    shot bidi-explicit
    check no_panic sh -c "! grep -qi panick $out/$scenario-ladybird.log"
    stop_gui
}

# Animated images (graphics2): kitty a=f/a=a frames, a relative placement and an animated GIF
# (iTerm2). Four quick frames must include both the red and the blue kitty frame, and the
# relative child (green) must be drawn.
frac() { # frac FILE COLOUR: fraction of the frame within 12% of COLOUR
    convert "$1" -fuzz 12% -fill black +opaque "$2" -fill white -opaque "$2" \
        -colorspace gray -format '%[fx:mean]' info: 2>/dev/null
}
sc_images() {
    convert -size 80x40 xc:'#ff00ff' xc:'#00ffff' -set delay 30 -loop 0 /tmp/anim.gif 2>/dev/null
    start_gui || return 1
    focus
    line 'clear; python3 /live/fixtures/anim.py /tmp/anim.gif; echo; echo anim done'
    sleep 1
    local reds=0 blues=0 greens=0 mag=0 cyan=0
    # At uneven intervals: at even ones an animation can look as if it stood still.
    for i in $(seq 1 16); do
        SETTLE=0.$((i * 7 % 10)) shot "anim-$i"
        local f
        f=$(printf '%s/%s-%02d-%s.png' "$out" "$scenario" "$n" "anim-$i")
        r=$(frac "$f" '#ff0000'); b=$(frac "$f" '#0000ff'); g=$(frac "$f" '#00ff00')
        m=$(frac "$f" '#ff00ff'); c=$(frac "$f" '#00ffff')
        log "frame $i red=$r blue=$b green=$g magenta=$m cyan=$c"
        awk "BEGIN{exit !($r > 0.004)}" && reds=$((reds + 1))
        awk "BEGIN{exit !($b > 0.004)}" && blues=$((blues + 1))
        awk "BEGIN{exit !($g > 0.0005)}" && greens=$((greens + 1))
        awk "BEGIN{exit !($m > 0.001)}" && mag=$((mag + 1))
        awk "BEGIN{exit !($c > 0.001)}" && cyan=$((cyan + 1))
        [ "$i" -ge 4 ] && [ $((reds * blues * mag * cyan)) -gt 0 ] && break
    done
    check kitty_animates sh -c "[ $reds -gt 0 ] && [ $blues -gt 0 ]"
    check relative_child_drawn sh -c "[ $greens -gt 0 ]"
    check gif_animates sh -c "[ $mag -gt 0 ] && [ $cyan -gt 0 ]"
    check no_panic sh -c "! grep -qi panick $out/$scenario-ladybird.log"
    stop_gui
}

# A long-lived second client so the GUI draws a presence badge.
presence_client() {
    python3 /live/fixtures/presence.py "$H/ladybird.sock" "$1" "$2" &
    PRES_PID=$!
}

sc_chrome() {
    start_gui || return 1
    focus
    line 'echo one; ls /; echo two'
    key ctrl+shift+d; sleep 0.8
    line 'echo right pane'
    key ctrl+alt+shift+d; sleep 0.8
    line 'echo below pane'
    shot splits
    key ctrl+shift+t; sleep 0.8
    line 'echo second tab'
    shot tabs
    key ctrl+shift+b
    shot sidebar
    key ctrl+shift+b
    key ctrl+shift+p; sleep 0.4
    typ split
    shot palette
    key Escape
    key ctrl+shift+comma
    shot settings
    key Escape
    key ctrl+shift+y
    shot history
    key Escape
    # copy mode and quick select (keyboard agent, v0.4.0); a no-op on builds without them.
    line 'clear; echo see https://example.org/docs and /etc/hosts at 3f2a9c1d8e7b; echo 192.168.1.20'
    key ctrl+shift+x
    key k k k
    shot copy-mode
    key Escape
    key ctrl+shift+space
    shot quick-select
    key Escape
    # agents overview: pane statuses set from the CLI, as an agent would.
    local panes
    panes=$(lb ls 2>/dev/null | grep -o '\bp[0-9]\+\b' | sort -u)
    set -- $panes
    [ $# -ge 1 ] && lb status "$1" working -r 'compiling' >/dev/null 2>&1
    [ $# -ge 2 ] && lb status "$2" waiting -r 'needs approval' >/dev/null 2>&1
    [ $# -ge 3 ] && lb status "$3" failed -r 'tests failed' >/dev/null 2>&1
    local last=${!#}
    presence_client Mina "${last:-p1}"
    key ctrl+shift+b
    shot agents-presence
    key ctrl+shift+j
    shot activity
    key ctrl+shift+j
    key ctrl+shift+b
    kill "$PRES_PID" 2>/dev/null
    # config toast: a broken init.lua, then the fix.
    printf 'ladybird.set { theme = \n' >>"$H/init.lua"
    sleep 1.2
    shot toast-error
    printf '%s\n' "$INIT_LUA" >"$H/init.lua"
    SETTLE=0.4 shot toast-reloaded
    stop_gui
}

sc_korean() {
    INIT_LUA="ladybird.set { locale = 'ko' }" start_gui || return 1
    focus
    line 'echo 안녕하세요 한국어 화면'
    key ctrl+shift+b
    shot ko-sidebar
    key ctrl+shift+b
    key ctrl+shift+p
    shot ko-palette
    key Escape
    key ctrl+shift+comma
    shot ko-settings
    key Escape
    stop_gui
}

sc_clipboard() {
    start_gui || return 1
    focus
    printf 'pasted-from-xclip' | xclip -selection clipboard
    typ 'echo '
    key ctrl+shift+v
    key Return
    shot paste
    check paste_shown sh -c "lb capture p1 2>/dev/null | grep -q 'pasted-from-xclip'"
    # drag-select the word "pasted-from-xclip" on the output line, then copy.
    line 'clear; echo COPYME-12345'
    sleep 0.5
    xdotool mousemove 12 40 mousedown 1 mousemove 120 40 mouseup 1
    key ctrl+shift+c
    sleep 0.3
    xclip -selection clipboard -o >"$out/clipboard-copied.txt" 2>/dev/null
    shot copy-selection
    check copy_to_xclip grep -q 'COPYME' "$out/clipboard-copied.txt"
    stop_gui
}

# A key sequence that types something, for the checks of input methods.
SEQUENCE='ladybird.bind("ctrl+b g", function(ctx) ladybird.send(ctx.pane, "seq-") end)'

sc_ime() {
    # ibus over XIM with the Hangul engine. ibus-hangul starts in Latin mode; the Hangul key
    # (or shift+space) switches it to Hangul input.
    export GTK_IM_MODULE=ibus QT_IM_MODULE=ibus XMODIFIERS=@im=ibus
    ibus-daemon --xim --daemonize --replace >/tmp/ibus.log 2>&1
    sleep 2
    ibus engine hangul >>/tmp/ibus.log 2>&1
    INIT_LUA="$SEQUENCE ladybird.bind('ctrl+b n', 'split.right')" start_gui || return 1
    focus
    typ 'echo '
    xdotool key Hangul 2>>/tmp/ibus.log || key shift+space
    sleep 0.5
    # "dkssudgktpdy" on a 2-set keyboard is 안녕하세요; slow, so each jamo is its own event.
    xdotool type --delay ${IME_DELAY:-120} 'dkssudgktpdy'
    sleep 1
    shot hangul-preedit
    # Return with a syllable still in preedit: ibus-hangul commits 요 first, then the key.
    key Return
    sleep 0.8
    shot hangul-ime
    cp /tmp/ibus.log "$out/ibus.log"
    lb capture p1 >"$out/ime-capture.txt" 2>/dev/null
    check hangul_typed grep -q '^안녕하세요' "$out/ime-capture.txt"
    # Where letters are commands, Latin letters count although Hangul is on. Afterwards it is there again, still in
    # Hangul. A letter or Escape that went to the shell would spoil the line.
    after() { # after NAME WANT KEYS...
        local name=$1 want=$2; shift 2
        xdotool key Hangul; sleep 0.3
        line 'clear; echo 12345'; typ 'echo '
        xdotool key Hangul; sleep 0.3
        key "$@"; sleep 0.8
        xdotool type --delay ${IME_DELAY:-120} 'dkssud'
        sleep 0.8; key Return
        check "$name" wait_for 8 sh -c "lb capture p1 | grep -q '^$want *\$'"
        shot "$name"
    }
    after hangul_after_sequence seq-안녕 ctrl+b g
    # Escape is for ibus-hangul the key that goes back to Latin letters (its setting off-keys), whatever window is in
    # front, so Hangul is switched on again here.
    after hangul_after_copy_mode 안녕 ctrl+shift+x k k Escape Hangul
    after hangul_after_labels 안녕 ctrl+shift+space Escape Hangul
    lb capture p1 >>"$out/ime-capture.txt" 2>/dev/null

    # Hangul stays on from here on. n is ㅜ to the input method, which puts it together with the next letter.
    hangul() { xdotool type --delay "${IME_DELAY:-120}" "$1"; sleep 0.3; }
    key ctrl+b; sleep 0.3; key n
    check hangul_sequence_splits wait_for 10 sh -c "lb capture p2 | grep -q '\\$'"
    sleep 1
    hangul 'gksrmf'         # 한글
    shot hangul-after-a-vowel
    key Return
    check hangul_after_a_vowel wait_for 5 sh -c "lb capture p2 | grep -q '\\$ 한글\$'"

    # Copy mode: letters are commands, and what it looks for is text.
    key ctrl+shift+x; sleep 0.5
    hangul 'gg'
    key slash; sleep 0.3
    hangul 'gksrmf'
    shot hangul-in-copy-mode
    key Return; sleep 0.5
    hangul 'vey'
    sleep 0.5
    timeout 5 xclip -selection clipboard -o >"$out/ime-copied.txt" 2>/dev/null
    check hangul_in_copy_mode grep -qx 한글 "$out/ime-copied.txt"

    # The other pane gets the keyboard while 값 is being composed. Back again: what the input method takes
    # back of 닭 then is as many characters here, the last letter as well.
    hangul 'rkskekfkrkqt'   # 가나다라값
    xdotool mousemove 300 500 click 1; sleep 0.5
    hangul 'ekfr'           # 닭
    shot hangul-other-pane
    lb capture p2 >"$out/ime-capture-2.txt" 2>/dev/null
    check hangul_stays grep -q '\$ 가나다라값$' "$out/ime-capture-2.txt"
    xdotool mousemove 900 500 click 1; sleep 0.5
    key BackSpace BackSpace BackSpace BackSpace; sleep 0.3
    hangul 'sk'             # 나
    shot hangul-backspace
    key Return; sleep 0.8
    lb capture p1 >"$out/ime-capture-1.txt" 2>/dev/null
    lb capture p2 >"$out/ime-capture-2.txt" 2>/dev/null
    check hangul_other_pane grep -q '\$ 닭$' "$out/ime-capture-1.txt"
    check hangul_backspace grep -q '\$ 가나$' "$out/ime-capture-2.txt"
    stop_gui
    # The engine stays in Hangul mode: without this every later scenario types Hangul.
    ibus exit >>/tmp/ibus.log 2>&1
    unset GTK_IM_MODULE QT_IM_MODULE XMODIFIERS
    sleep 0.5
}

# The server dies and the disk fills up under a running window. /small is a 6 MiB tmpfs (run.sh), so no real disk
# is touched.
panes() { lb ls 2>/dev/null | grep -o '\bp[0-9]\+\b' | sort -u | wc -l | tr -d ' '; }
wait_for() { # wait_for SECONDS CMD...
    local t=$1; shift
    for _ in $(seq $((t * 5))); do "$@" >/dev/null 2>&1 && return 0; sleep 0.2; done
    return 1
}
sc_faults() {
    start_gui || return 1
    focus
    line 'echo before the crash'
    key ctrl+shift+d; sleep 0.8
    line 'echo right pane'
    key ctrl+shift+t; sleep 0.8
    line 'echo second tab'
    sleep 1
    local before old
    before=$(panes)
    old=$(lb --json server status | python3 -c 'import json,sys; print(json.load(sys.stdin)["pid"])')
    shot before-kill
    kill -9 "$old"
    sleep 0.3
    shot offline
    # The window starts a new server by itself and shows the same tabs and splits.
    wait_for 20 sh -c "lb --json server status | grep -v '\"pid\": *$old\\b' | grep -q '\"pid\"'"
    check server_restarted sh -c "[ \"\$(lb --json server status | python3 -c 'import json,sys; print(json.load(sys.stdin)[\"pid\"])')\" != $old ]"
    sleep 2
    check panes_restored test "$(panes)" = "$before"
    focus; line 'echo typed after the crash'
    sleep 0.5
    shot after-kill
    check typing_works sh -c "for p in \$(lb ls | grep -o '\bp[0-9]*\b' | sort -u); do lb capture \$p; done | grep -q '^typed after the crash'"
    stop_gui

    [ -d /small ] || { log 'no /small tmpfs: full disk not tested'; return 0; }
    export TMPDIR=/small
    H=$(mktemp -d /small/lbhome.XXXX); unset TMPDIR
    export LADYBIRD_HOME=$H
    ladybird >"$out/$scenario-full.log" 2>&1 &
    GUI_PID=$!
    W=$(timeout 30 xdotool search --sync --onlyvisible --class dev.ladybird.Ladybird | head -1)
    xdotool windowmove "$W" 0 0 windowsize "$W" 1280 800 windowfocus --sync "$W" 2>/dev/null
    wait_for 10 lb ls; sleep 1.5
    cat /dev/zero >/small/ballast 2>/dev/null
    check disk_is_full sh -c "[ \"\$(df --output=avail /small | tail -1)\" -lt 64 ]"
    focus
    key ctrl+shift+d; sleep 0.8
    line 'echo on a full disk'
    # Far more state than the last free block could hold.
    for i in $(seq 40); do lb new "full$i" >/dev/null 2>&1; done
    check save_error_shown wait_for 15 sh -c "lb server status | grep -q 'saving *FAILS'"
    check stop_refused sh -c "! lb kill-server 2>/dev/null"
    before=$(panes)
    key ctrl+shift+j
    shot full-disk
    key ctrl+shift+j
    rm /small/ballast
    check saving_recovers wait_for 20 sh -c "! lb server status | grep -q FAILS"
    kill -9 "$(lb --json server status | python3 -c 'import json,sys; print(json.load(sys.stdin)["pid"])')"
    sleep 1
    wait_for 20 lb ls; sleep 2
    check nothing_lost test "$(panes)" = "$before"
    check no_panic sh -c "! grep -qi panick $out/$scenario-*.log"
    stop_gui
}

# One task for several agents (docs/fleet.md), from the panel: merge one, meet a conflict, stop
# one, clean up. The agents are fixtures/agent.sh. Needs git (Dockerfile); its repository is in /tmp.
fleet_panel() { key ctrl+shift+p; sleep 0.5; typ fleets; sleep 0.5; key Return; sleep 1; }
attempt_is() { # attempt_is ATTEMPT EXPR: a Python expression over the attempt `a`
    lb --json fleet list --all | python3 -c 'import json,sys
a=[a for f in json.load(sys.stdin)["fleets"] for a in f["attempts"] if a["id"]==sys.argv[1]][0]
sys.exit(not eval(sys.argv[2]))' "$1" "$2"
}
sc_fleet() {
    if ! command -v git >/dev/null; then
        log 'the image has no git: run.sh fleet --rebuild-image'
        check git_in_image false
        return 1
    fi
    local repo=/tmp/fleet-repo kinds
    export JOBS=/tmp/fleet-jobs
    rm -rf "$repo" "$JOBS"; mkdir -p "$repo" "$JOBS"
    git config --global user.name demo; git config --global user.email demo@example.org
    git -C "$repo" init -q -b main
    printf 'one\ntwo\n' >"$repo/list.txt"; git -C "$repo" add .; git -C "$repo" commit -qm start
    echo 'echo three >>list.txt; git commit -qam "Add three"' >"$JOBS/claude-1"
    echo 'echo drei >>list.txt; echo note >notes.txt' >"$JOBS/claude-2"
    echo 'sleep 600' >"$JOBS/codex-1"
    start_gui || return 1
    focus
    key ctrl+shift+p; sleep 0.5; typ fleets
    shot palette-without
    key Escape; sleep 0.3
    kinds=/live/fixtures/agent.sh
    check started lb fleet run 'Add the third line' --cwd "$repo" -a 'claude*2' -a codex \
        --bin "claude=$kinds" --bin "codex=$kinds" --check 'test -f notes.txt'
    check done_1 wait_for 20 attempt_is claude-1 'a["state"]=="done" and a["check"]["state"]=="failed"'
    check done_2 wait_for 20 attempt_is claude-2 'a["state"]=="done" and a["check"]["state"]=="passed"'
    focus; fleet_panel
    shot panel
    # Tab goes through the buttons: Clean up, Pick files, Merge, Go to pane, Review.
    key Tab Tab Return
    shot pick-files
    key Escape; sleep 0.3
    shot panel-again
    key Tab Return
    shot merge-question
    key Return
    check merged wait_for 10 attempt_is claude-1 'a["merged"] and not a["merged"]["files"]'
    check main_has_it grep -qx three "$repo/list.txt"
    sleep 0.5
    shot merged
    key Down Tab Tab Tab Return; sleep 0.5
    shot commit-question
    key Return; sleep 1.5
    shot conflict
    # It offers to start the merge all the same. That question starts on Cancel too.
    key Return; sleep 0.5
    shot conflict-said
    check conflict_left_main_alone sh -c "[ -z \"\$(git -C $repo status --porcelain -uno)\" ] && ! grep -q drei $repo/list.txt"
    # The running one: Clean up, Stop, Review, Go to pane. The question starts on Cancel.
    key Down Tab Tab Return; sleep 0.5
    shot stop-question
    key Return; sleep 0.5
    check cancel_stops_nothing attempt_is codex-1 'a["state"]=="running"'
    key Tab Tab Return; sleep 0.5; key Tab Return
    check stopped wait_for 10 attempt_is codex-1 'a["state"]=="stopped"'
    # Cleaning up keeps the unmerged one, and asks once more before it takes that too.
    key Tab Return; sleep 0.5; key Return; sleep 1.5
    shot force-question
    check unmerged_kept attempt_is claude-2 'not a["cleaned"]'
    key Tab Return
    check cleaned wait_for 10 attempt_is claude-2 'a["cleaned"]'
    check no_worktrees_left sh -c "[ \"\$(git -C $repo worktree list | wc -l)\" = 1 ]"
    sleep 0.5
    shot cleaned
    check no_panic sh -c "! grep -qi panick $out/$scenario-*.log"
    stop_gui

    [ -d /small ] || { log 'no /small tmpfs: full disk not tested'; return 0; }
    # No room for the worktrees: the run is refused or every attempt fails, and nothing is left.
    H=$(mktemp -d /tmp/lbhome.XXXX); export LADYBIRD_HOME=$H
    local small=/small/repo
    rm -rf /small/*; git init -q -b main "$small"
    head -c 1500000 /dev/urandom >"$small/big"; git -C "$small" add .; git -C "$small" commit -qm big
    dd if=/dev/zero of=/small/ballast bs=1k count=$(( $(df --output=avail /small | tail -1) - 600 )) 2>/dev/null
    lb fleet run 'No room' --cwd "$small" -a 'claude*2' --bin "claude=$kinds" -w -t 20 >"$out/$scenario-full-disk.txt" 2>&1
    check full_disk_fails test $? -ne 0
    check full_disk_says_why grep -qi 'disk full' "$out/$scenario-full-disk.txt"
    check full_disk_leaves_nothing sh -c "[ \"\$(git -C $small worktree list | wc -l)\" = 1 ] && [ -z \"\$(git -C $small branch --list 'lb/*')\" ]"
    rm -f /small/ballast; rm -rf "$small"
    lb kill-server >/dev/null 2>&1
}

# A notification of the desktop and the hint that the window wants attention, both only while somebody looks at
# another window and has switched notifications on.
sc_notify() {
    local said=$out/notify-said.txt
    dunst -print >"$said" 2>/dev/null &
    local dunst=$!
    wait_for 10 gdbus call --session -d org.freedesktop.DBus -o /org/freedesktop/DBus \
        -m org.freedesktop.DBus.NameHasOwner org.freedesktop.Notifications
    INIT_LUA="ladybird.set { notifications = true }" start_gui -u LADYBIRD_NO_NOTIFY -u LADYBIRD_NO_OSASCRIPT || return 1
    focus
    line 'echo waiting for news'
    xev >/dev/null 2>&1 &
    local other=$!
    xdotool windowfocus --sync "$(timeout 10 xdotool search --sync --onlyvisible --name 'Event Tester' | head -1)"
    sleep 0.5
    lb notify 'Build finished' 'All 12 tests passed'
    check notification_shown wait_for 10 grep -q 'All 12 tests passed' "$said"
    check title_shown grep -q 'Build finished' "$said"
    check urgency_hint wait_for 5 sh -c "xprop -id $W WM_HINTS | grep -qi urgency"
    shot notification
    kill "$other"
    # Looked at again: nothing asks for attention any more.
    focus
    check hint_gone wait_for 5 sh -c "! xprop -id $W WM_HINTS | grep -qi urgency"
    check no_panic sh -c "! grep -qi panick $out/$scenario-ladybird.log"
    stop_gui
    kill "$dunst"
}

# The window under Wayland, as most Linux desktops have it: sway without a screen, a keyboard and a mouse from
# fixtures/wayland.py, the clipboard of other programs, and a screen of higher density.
sc_wayland() { wayland || fail=1; }
wayland() (
    fail=0
    unset DISPLAY
    export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman XDG_SESSION_TYPE=wayland
    printf '%s\n' 'output HEADLESS-1 resolution 1280x800 scale 1' 'default_border none' >/tmp/sway.conf
    sway -c /tmp/sway.conf >"$out/wayland-sway.log" 2>&1 &
    wait_for 15 sh -c 'ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock "$XDG_RUNTIME_DIR"/wayland-[0-9]'
    SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock | head -1)
    WAYLAND_DISPLAY=$(basename "$(ls -d "$XDG_RUNTIME_DIR"/wayland-[0-9] | head -1)")
    export SWAYSOCK WAYLAND_DISPLAY
    mkfifo /tmp/do /tmp/done
    python3 -I "$fixtures/wayland.py" 1280x800 </tmp/do >/tmp/done &
    exec 8>/tmp/do 9</tmp/done
    # Without a command it waits until both devices are there.
    input() { [ $# = 0 ] || echo "$*" >&8; read -r -t 60 <&9; }
    input && check keyboard_and_mouse true || { check keyboard_and_mouse false; cat "$out/wayland-sway.log"; exit 1; }
    key() { input key "$@"; }
    typ() { input type "$1"; }
    shot() {
        n=$((n + 1))
        sleep "${SETTLE:-0.6}"
        grim "$(printf '%s/%s-%02d-%s.png' "$out" "$scenario" "$n" "$1")" && log "frame $1"
    }
    window_is() { # window_is EXPR: a Python expression over sway's node of the window, `w`
        swaymsg -t get_tree | python3 -c 'import json,sys
def nodes(n):
    yield n
    for c in n["nodes"] + n["floating_nodes"]: yield from nodes(c)
us="dev.ladybird.Ladybird"
w=[n for n in nodes(json.load(sys.stdin)) if us in (n.get("app_id"), n.get("window_properties",{}).get("class"))]
sys.exit(not (w and eval(sys.argv[1], {"w": w[0]})))' "$1"
    }
    size_is() { # size_is EXPR: over the columns and rows of the pane, `c` and `r`
        lb call state.get | python3 -c 'import json,sys
p=json.load(sys.stdin)["panes"]["p1"]
sys.exit(not eval(sys.argv[1], {"c": p["cols"], "r": p["rows"]}))' "$1"
    }
    says() { wait_for 10 sh -c "lb capture p1 | grep -q '$1'"; }
    start() { # start LOG [ENV=VAL ...]
        H=$(mktemp -d /tmp/lbhome.XXXX); export LADYBIRD_HOME=$H
        printf '%s\n' 'ladybird.set { notifications = true }' "$SEQUENCE" >"$H/init.lua"
        env LADYBIRD_TRACE=1 "${@:2}" ladybird >"$out/$1" 2>&1 &
        GUI_PID=$!
        wait_for 30 window_is 'w["rect"]["width"] == 1280' && wait_for 10 lb ls && sleep 1.5
    }

    # OpenGL by itself, as without a Vulkan driver: it goes on under X11, and says what is missing where there is none.
    swaymsg -q exec 'echo $DISPLAY >/tmp/x11'
    wait_for 10 test -s /tmp/x11
    start wayland-gl.log WGPU_BACKEND=gl DISPLAY="$(cat /tmp/x11)"; check window_gl test $? = 0
    check adapter_gl grep -q 'gpu.adapter Gl' "$out/wayland-gl.log"
    check under_x11 window_is 'w["shell"] == "xwayland"'
    line 'echo hello from gl ${LADYBIRD_X11-by itself}'
    check typing_gl says '^hello from gl by itself'
    shot gl
    check no_panic_gl sh -c "! grep -qi panick $out/wayland-gl.log"
    stop_gui
    WGPU_BACKEND=gl LADYBIRD_NO_SPAWN=1 LADYBIRD_HOME=$(mktemp -d /tmp/lbhome.XXXX) timeout 60 ladybird 2>"$out/wayland-nothing.log"
    check nothing_to_draw_with test $? = 1
    check says_what_is_missing grep -q mesa-vulkan-drivers "$out/wayland-nothing.log"

    start wayland-ladybird.log; check window test $? = 0
    check adapter_vulkan grep -q 'gpu.adapter Vulkan' "$out/wayland-ladybird.log"
    check fills_the_screen window_is 'w["rect"]["height"] == 800 and w["focused"]'
    line 'echo hello from wayland'
    check typing says '^hello from wayland'
    shot window
    key ctrl+shift+d; sleep 0.8
    check split test "$(panes)" = 2
    shot split
    key ctrl+shift+w; sleep 0.8

    # The clipboard, both ways.
    printf pasted-from-wayland | wl-copy
    typ 'echo '; key ctrl+shift+v Return
    check paste says '^pasted-from-wayland'
    line 'clear; echo COPYME-12345'
    sleep 0.5
    input move 12 40; input down; input move 60 41; input move 120 40; input up
    shot selection
    key ctrl+shift+c
    sleep 0.3
    timeout 5 wl-paste >"$out/wayland-copied.txt" 2>/dev/null
    check copy grep -q COPYME "$out/wayland-copied.txt"

    # Every wheel step scrolls back; typing goes to the end again.
    line 'clear; seq 500'
    sleep 0.5
    input wheel -5
    shot scrolled
    key ctrl+shift+k
    # A program that reads the mouse hears of each step three times, once for a line.
    line 'clear; printf "\e[?1000h\e[?1006hlistening "; read -rs -t 5 -d Z m; printf "\e[?1000l"; echo "$(grep -o "<64;" <<<"$m" | wc -l) steps"'
    says '^listening'
    input wheel -2
    check wheel says '^listening 6 steps'

    # The text of an input method arrives, and does so again after everything in which letters are commands.
    composed() { # composed NAME WANT [KEYS...]
        local name=$1 want=$2; shift 2
        line 'clear; echo 12345'; typ 'echo '
        [ $# = 0 ] || key "$@"
        sleep 0.8
        input compose 안녕; key Return
        check "$name" says "^$want *\$"
        shot "$name"
    }
    composed hangul 안녕
    composed hangul_after_sequence seq-안녕 ctrl+b g
    composed hangul_after_copy_mode 안녕 ctrl+shift+x k k Escape
    composed hangul_after_labels 안녕 ctrl+shift+space Escape
    line clear

    # Twice the density, then one and a half: fewer columns, and sharp letters.
    cols=$(lb call state.get | python3 -c 'import json,sys; print(json.load(sys.stdin)["panes"]["p1"]["cols"])')
    swaymsg -q output HEADLESS-1 scale 2
    check scale_2 wait_for 10 size_is "abs(c - $cols / 2) <= 3"
    line 'echo twice the density'
    check typing_at_2 says '^twice the density'
    shot scale-2
    swaymsg -q output HEADLESS-1 scale 1.5
    check scale_1_5 wait_for 10 size_is "abs(c - $cols / 1.5) <= 3"
    line 'echo one and a half'
    check typing_at_1_5 says '^one and a half'
    shot scale-1.5
    swaymsg -q output HEADLESS-1 scale 1
    check scale_1 wait_for 10 size_is "c == $cols"

    # Out of sight, it asks for attention.
    swaymsg -q workspace 2
    lb notify 'Build finished' 'All 12 tests passed'
    check urgent wait_for 5 window_is 'w["urgent"]'
    swaymsg -q workspace 1
    check no_panic sh -c "! grep -qi panick $out/wayland-ladybird.log"
    stop_gui
    swaymsg -q exit
    exit $fail
)

convert -size 240x120 gradient:'#e0405a'-'#3060e0' -gravity center -pointsize 28 \
    -fill white -annotate 0 'kitty/sixel' /tmp/img.png 2>/dev/null

case "$scenario" in
    all) for s in smoke backends text chrome korean clipboard ime images bidi faults fleet notify wayland; do scenario=$s; n=0; "sc_$s"; done; scenario=all ;;
    smoke|backends|text|chrome|korean|clipboard|ime|images|bidi|faults|fleet|notify|wayland) "sc_$scenario" ;;
    *) echo "unknown scenario: $scenario" >&2; exit 2 ;;
esac
exit $fail
