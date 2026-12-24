#!/bin/sh
# Stand-in for a coding agent in tests, named `claude` or `codex` when it is installed. It keeps
# conversations per folder and chooses among them the way the programs document it
# (https://code.claude.com/docs/en/sessions.md, https://learn.chatgpt.com/docs/developer-commands).
# Where they do not say what happens, it ends with an error. It talks to nobody.
#
# CLAUDE_CONFIG_DIR and CODEX_HOME say where its conversations are, as with the programs.
#
# A conversation exists from its first message on. That message is its title, which `claude` shows
# in the terminal's title. Every line typed is a message, but `/clear` starts another conversation
# and `/exit` ends the program. $HOME/opened gets one line for whatever a pane opens or asks.

name=${0##*/}
case $name in
claude) own=${CLAUDE_CONFIG_DIR-} ;;
codex) own=${CODEX_HOME-} ;;
esac
numbers="$HOME/conversations"
folder="${own:-$HOME}/conversations/$name/$(pwd -P | tr / -)"
mkdir -p "$folder" "$numbers"

# A name that no other conversation has.
number() {
    n=1
    until mkdir "$numbers/.$name-$n" 2>/dev/null; do n=$((n + 1)); done
}

note() { printf '%s %s %s\n' "$LADYBIRD_PANE" "$1" "$2" >>"$HOME/opened"; }

# What the terminal shows as the title: the conversation's (claude), or the folder (codex).
title() {
    case $name in
    claude) printf '\033]0;\342\234\263 %s\007' "${1:-Claude Code}" ;;
    *) printf '\033]0;%s\007' "$(basename "$(pwd -P)")" ;;
    esac
}

new() {
    number
    enter "$name-$n"
}

enter() {
    id=$1
    # What is only copied (`branch`) is not opened.
    [ -z "$copy" ] || return 0
    note open "$id"
    [ -f "$folder/$id" ] && title "$(cat "$folder/$id")" || title ""
    printf 'in %s\n' "$id"
}

say() {
    [ -f "$folder/$id" ] || { printf '%s' "$1" >"$folder/$id" && title "$1"; }
    echo "$id" >>"$folder/order"
    printf 'heard %s\n' "$1"
}

die() {
    echo "$1" >&2
    exit 1
}

last() {
    [ -f "$folder/order" ] || die "No conversation found to continue"
    enter "$(tail -n 1 "$folder/order")"
}

# The list, narrowed to $1. The test types the id of the one it wants.
pick() {
    [ -f "$folder/order" ] || die "No conversations found to resume"
    note asks "${1:--}"
    printf 'choose %s\n' "$1"
    while IFS= read -r want; do
        [ -f "$folder/$want" ] && { enter "$want" && return; }
    done
    exit 0
}

# An id (claude-3), or for claude the title of exactly one conversation.
this() {
    case $1 in
    "$name"-*)
        [ -f "$folder/$1" ] || die "No conversation found with session ID: $1"
        enter "$1"
        return
        ;;
    esac
    [ "$name" = claude ] || die "No saved session found with ID $1"
    found=$(cd "$folder" && grep -lxF -- "$1" "$name"-* 2>/dev/null)
    case $found in
    *"$name"-*"$name"-* | '') pick "$1" ;;
    *) enter "$found" ;;
    esac
}

# A copy of the conversation just chosen, under an id of its own.
branch() {
    from=$id copy=''
    note copy "$from"
    number
    cp "$folder/$from" "$folder/$name-$n"
    enter "$name-$n"
}

# Whom to send a signal: in a shell the program leads its process group.
echo "$PPID" >"$HOME/pid-$LADYBIRD_PANE"
printf 'arguments:%s\n' "$(printf ' [%s]' "$@")"
how=new which='' copy='' prompt=''
while [ $# -gt 0 ]; do
    case $name:$1 in
    claude:-c | claude:--continue) how=last ;;
    claude:-r | claude:--resume)
        how=pick
        case ${2:--} in
        -*) ;;
        *) how=this which=$2 && shift ;;
        esac
        ;;
    claude:--fork-session) copy=1 ;;
    codex:resume) how=pick ;;
    codex:fork) how=pick copy=1 ;;
    codex:--last) how=last ;;
    codex:--all) ;;
    *:--model | *:-m | *:--add-dir | *:--mcp-config | *:--sandbox | codex:-c) shift ;;
    *:-*) ;;
    *)
        if [ "$name" = codex ] && [ "$how" = pick ]; then
            how=this which=$1
        else
            prompt=$1
        fi
        ;;
    esac
    shift
done
case $how in
new) new ;;
last) last ;;
pick) pick '' ;;
this) this "$which" ;;
esac
[ -n "$copy" ] && branch
[ -n "$prompt" ] && say "$prompt"
while IFS= read -r line; do
    case $line in
    '') ;;
    /clear) new ;;
    /exit) exit 0 ;;
    *) say "$line" ;;
    esac
done
