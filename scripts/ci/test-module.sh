#!/usr/bin/env bash
# Run one test module of a crate's single `integration` test binary, and fail if
# the filter matched no tests.
#
#   scripts/ci/test-module.sh <package> <module> [extra cargo args...]
#   scripts/ci/test-module.sh quickthorn-vfs hostile_local
#   scripts/ci/test-module.sh quickthorn-cli crash_recovery --features dev-fixtures
#
# Why the check: `cargo test <filter>` exits 0 when the filter matches nothing,
# so a renamed or cfg'd-out module would leave a CI step green over an empty
# run. Requiring at least one test to run turns that into a failure.
set -euo pipefail

pkg=$1
module=$2
shift 2

out=$(mktemp)
trap 'rm -f "$out"' EXIT

cargo test -p "$pkg" "$@" --test integration "${module}::" -- --nocapture 2>&1 | tee "$out"

if ! grep -Eq '^running [1-9][0-9]* tests?' "$out"; then
  echo "::error::no tests ran for ${pkg} module '${module}' (renamed, removed, or cfg'd out?)"
  exit 1
fi
