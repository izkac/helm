#!/usr/bin/env bash
# Run native-input (XTest) Playwright specs on a private Xephyr display, so
# real pointer and key input never reaches the operator's own session.
#
#   e2e/run-isolated-native.sh e2e/pane-mouse-actions-drops.spec.ts [playwright args…]
#
# Needs Xephyr, metacity (wmctrl resizes need a window manager) and
# dbus-run-session. Both the window manager and the specs use
# helpers/isolated-session-bus.conf, which has no service directories: the
# host bus auto-starts Nemo as org.freedesktop.FileManager1 on the real
# display, which would both leak windows and take over the Properties route.
# Build first: `npm run build`, then from the repo root
# `cargo build -p quickthorn-desktop --features e2e-testing --release --target-dir target-e2e`
# and, for external drops,
# `cargo build -p quickthorn-desktop --release --example e2e_drag_source --target-dir target-e2e`.
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)"
frontend="$repo_root/apps/quickthorn-desktop/frontend"
bus_conf="$frontend/e2e/helpers/isolated-session-bus.conf"

if [[ $# -eq 0 ]]; then
  echo "usage: $0 <spec…> [playwright args…]" >&2
  exit 2
fi
if [[ -e /tmp/quickthorn-playwright.sock ]]; then
  echo 'An existing Quickthorn Playwright socket is present; refusing to replace another app connection.' >&2
  exit 1
fi

# First free display from :94 up. This check and Xephyr's claim on it are not
# atomic, so two runs started in the same second could pick the same number;
# Xephyr then fails to start and the run exits below rather than sharing a
# display. Serialise runs (or retry) if that ever shows up.
display=94
while [[ -e /tmp/.X11-unix/X$display || -e /tmp/.X$display-lock ]] ||
  grep -Eq "[[:space:]]@?/tmp/\.X11-unix/X${display}$" /proc/net/unix; do
  display=$((display + 1))
done

pids=()
cleanup() {
  for pid in "${pids[@]}"; do
    kill -TERM -- "-$pid" 2>/dev/null || true
  done
}
trap cleanup EXIT

# WSLg mounts the host socket directory read-only. Linux's abstract Unix
# transport still supports the same private display without enabling TCP or
# changing the host mount. Re-enable local after unix disables both aliases.
transport=()
if [[ ! -w /tmp/.X11-unix ]]; then
  transport=(-nolisten unix -listen local)
fi

# Xephyr draws its window on the host display; nothing else touches it.
setsid Xephyr ":$display" -screen 1600x1000 -ac -br -noreset -nolisten tcp "${transport[@]}" &
xephyr_pid=$!
pids+=("$xephyr_pid")
owns_display() {
  local lock_pid
  kill -0 "$xephyr_pid" 2>/dev/null || return 1
  read -r lock_pid 2>/dev/null < "/tmp/.X$display-lock" || return 1
  [[ "$lock_pid" == "$xephyr_pid" ]]
}
for _ in $(seq 50); do
  owns_display && DISPLAY=":$display" xprop -root >/dev/null 2>&1 && owns_display && break
  sleep 0.2
done
owns_display && DISPLAY=":$display" xprop -root >/dev/null 2>&1 && owns_display || { echo "Owned Xephyr :$display did not start" >&2; exit 1; }

DISPLAY=":$display" setsid dbus-run-session --config-file="$bus_conf" -- \
  metacity --replace --sm-disable &
pids+=("$!")
for _ in $(seq 50); do
  DISPLAY=":$display" xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q 'window id' && break
  sleep 0.2
done

cd "$frontend"
DISPLAY=":$display" GDK_BACKEND=x11 NO_AT_BRIDGE=1 \
  QUICKTHORN_DESKTOP_BIN="${QUICKTHORN_DESKTOP_BIN:-$repo_root/target-e2e/release/quickthorn-desktop}" \
  QUICKTHORN_E2E_DRAG_SOURCE_BIN="${QUICKTHORN_E2E_DRAG_SOURCE_BIN:-$repo_root/target-e2e/release/examples/e2e_drag_source}" \
  dbus-run-session --config-file="$bus_conf" -- \
  npx playwright test -c e2e/playwright.config.ts --reporter=line "$@"
