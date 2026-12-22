#!/usr/bin/env bash
# Fake coding agent for e2e kill -9 / restore tests.
# Reports a resume command pointing back to itself, sets status=working,
# then emits a tick line every 0.2s.

set -euo pipefail

name="${1:-agent}"
script_dir="$(cd "$(dirname "$0")" && pwd)"
self="$script_dir/$(basename "$0")"

shquote() {
    local s="$1"
    case "$s" in
        *[[:space:]\'\"\\$\`\&\;\|\<\>\(\)\{\}\[\]*?!]*)
            printf "'%s'" "$(printf '%s' "$s" | sed "s/'/'\\\\''/g")"
            ;;
        *)
            printf '%s' "$s"
            ;;
    esac
}

trap 'exit 0' TERM INT

# OSC 7711: resume command + working status
printf '\033]7711;resume=%s %s\007' "$(shquote "$self")" "$(shquote "$name")"
printf '\033]7711;status=working;reason=running\007'

i=0
while true; do
    i=$((i + 1))
    printf 'tick %s %d\n' "$name" "$i"
    sleep 0.2
done
