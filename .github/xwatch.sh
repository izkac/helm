#!/usr/bin/env bash
# TEMPORARY: logs every window that appears, and every change of the active one.
stamp() { while IFS= read -r line; do echo "$(date +%s.%3N) $1 $line"; done; }
xprop -root -spy _NET_ACTIVE_WINDOW _NET_CLIENT_LIST_STACKING 2>&1 | stamp PROP &
xev -root -event substructure 2>&1 | grep --line-buffered -E "CreateNotify|MapNotify|UnmapNotify|DestroyNotify|ReparentNotify|window 0x" | stamp XEV &
prev=""
while :; do
  now="$(xwininfo -root -tree 2>/dev/null | grep -E '^ +0x' | grep -vE '\+-[0-9]{3,}-[0-9]{3,} ' )"
  focus="$(xdotool getwindowfocus 2>/dev/null)"
  if [ "$now|$focus" != "$prev" ]; then
    echo "$(date +%s.%3N) TREE focus=$(printf 0x%x "${focus:-0}")"; echo "$now" | cut -c1-150 | head -30
    prev="$now|$focus"
  fi
  sleep .1
done
