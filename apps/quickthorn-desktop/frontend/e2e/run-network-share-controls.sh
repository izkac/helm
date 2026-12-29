#!/usr/bin/env bash
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../../.." && pwd)"
if [[ -e /tmp/quickthorn-playwright.sock ]]; then
  echo 'An existing Quickthorn Playwright socket is present; refusing to replace another app connection.' >&2
  exit 1
fi
export CARGO_INCREMENTAL=0
export QUICKTHORN_DESKTOP_BIN="${QUICKTHORN_DESKTOP_BIN:-$repo_root/target/release/quickthorn-desktop}"
cd "$repo_root/apps/quickthorn-desktop/frontend"
npx playwright test -c e2e/playwright.config.ts network-share-controls.spec.ts network-location-identity.spec.ts networking-assisted-mount.spec.ts
