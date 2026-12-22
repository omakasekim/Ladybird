#!/usr/bin/env bash
# Runs inside the ladybird-live container (see run.sh): Xvfb :99, then one scenario that
# drives the real GUI with xdotool and saves frames to /out/<scenario>-NN-<name>.png.
#
#   inside.sh SCENARIO      (all | smoke | backends | text | chrome | korean | clipboard | ime)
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
    if [ -z "$W" ]; then log "no visible window"; return 1; fi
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

# Bidi and Arabic joining (bidi agent; docs/bidi.md): implicit mode, explicit mode (CSI 8 l),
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
    for i in 1 2 3 4 5 6; do
        SETTLE=0.27 shot "anim-$i"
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

sc_ime() {
    # ibus over XIM with the Hangul engine. ibus-hangul starts in Latin mode; the Hangul key
    # (or shift+space) switches it to Hangul input.
    export GTK_IM_MODULE=ibus QT_IM_MODULE=ibus XMODIFIERS=@im=ibus
    ibus-daemon --xim --daemonize --replace >/tmp/ibus.log 2>&1
    sleep 2
    ibus engine hangul >>/tmp/ibus.log 2>&1
    start_gui || return 1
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
    stop_gui
}

convert -size 240x120 gradient:'#e0405a'-'#3060e0' -gravity center -pointsize 28 \
    -fill white -annotate 0 'kitty/sixel' /tmp/img.png 2>/dev/null

case "$scenario" in
    all) for s in smoke backends text chrome korean clipboard ime images bidi; do scenario=$s; n=0; "sc_$s"; done; scenario=all ;;
    smoke|backends|text|chrome|korean|clipboard|ime|images|bidi) "sc_$scenario" ;;
    *) echo "unknown scenario: $scenario" >&2; exit 2 ;;
esac
exit $fail
