#!/bin/bash
# A stand-in for a coding agent, for the fleet scenario only: no model, no network. What an
# attempt does is in $JOBS/<attempt>; it reports its state the way integrated agents do.
printf 'stand-in agent %s\n' "$LB_ATTEMPT"
printf '\033]7711;status=working\007'
. "$JOBS/$LB_ATTEMPT"
printf '\033]7711;status=done\007'
exec cat
