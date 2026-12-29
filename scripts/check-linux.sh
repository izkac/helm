#!/usr/bin/env bash
# Check the current working tree on Linux from a Windows machine: the tests of the
# given crates, then Clippy on the whole workspace. Run it from Git Bash.
#
#   scripts/check-linux.sh                    # quickthorn-platform, quickthorn-vfs, quickthorn-ops
#   scripts/check-linux.sh quickthorn-ops           # only this crate's tests
#   scripts/check-linux.sh quickthorn-ops folders_  # only tests matching the filter
#
# Uncommitted and new files are included; ignored files are not. The copy and its
# build output stay in ~/.cache/quickthorn-linux-check inside WSL, so a second run only
# rebuilds what changed. Delete that folder to get the space back.
#
# QUICKTHORN_WSL_DISTRO picks another distribution (default: Ubuntu). Read "Local VM
# safeguards" in docs/monorepo.md first: WSL needs its CPU and memory limits.
set -euo pipefail
cd "$(dirname "$0")/.."

crates="${1:-quickthorn-platform quickthorn-vfs quickthorn-ops}"
filter="${2:-}"
if [[ ! "$crates$filter" =~ ^[A-Za-z0-9_:\ -]*$ ]]; then
  echo "error: crate names and the test filter may only hold letters, digits, _, - and :" >&2
  exit 2
fi

# Git Bash would otherwise rewrite Linux paths into Windows ones.
export MSYS_NO_PATHCONV=1
in_wsl() { wsl.exe -d "${QUICKTHORN_WSL_DISTRO:-Ubuntu}" -- "$@"; }

if [ "$(in_wsl nproc | tr -d '\r')" -ge "${NUMBER_OF_PROCESSORS:-0}" ]; then
  echo "error: WSL sees every processor, so its limits are not active." >&2
  echo "See 'Local VM safeguards' in docs/monorepo.md." >&2
  exit 1
fi

echo "== Copying the working tree"
# `ls-files` also names files deleted but not yet committed; tar must not see them.
git ls-files -z --cached --others --exclude-standard |
  while IFS= read -r -d '' file; do [ -e "$file" ] && printf '%s\0' "$file"; done |
  tar -c --null -T - |
  in_wsl bash -c 'set -e; cd; mkdir -p .cache/quickthorn-linux-check/src; cd .cache/quickthorn-linux-check
    rm -rf incoming; mkdir incoming; tar -x -C incoming
    # By content, and with new dates: Cargo rebuilds exactly what changed.
    rsync -rlpc --delete incoming/ src/; rm -rf incoming'

in_wsl bash -s -- "$crates" "$filter" <<'LINUX'
set -euo pipefail
# One stream: WSL overwrites its own output when both go to one Windows file.
exec 2>&1
[ -f ~/.cargo/env ] && . ~/.cargo/env
cd ~/.cache/quickthorn-linux-check/src
export CARGO_TARGET_DIR=~/.cache/quickthorn-linux-check/target
packages=()
for crate in $1; do packages+=(-p "$crate"); done
status=0
echo "== Tests: $1 $2"
# A stuck test must not hold the machine for hours.
timeout 45m cargo test "${packages[@]}" --lib --test integration --jobs 2 --no-fail-fast \
  -- --test-threads=2 $2 </dev/null || status=$?
if [ -z "$2" ]; then
  echo "== Clippy: workspace"
  timeout 45m cargo clippy --workspace --all-targets --jobs 2 -- -D warnings </dev/null || status=$?
fi
[ "$status" = 0 ] && echo "== Linux check passed" || echo "== Linux check FAILED ($status)"
exit "$status"
LINUX
