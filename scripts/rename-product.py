#!/usr/bin/env python3
"""Rename the product in every tracked file and path.

    python scripts/rename-product.py <new-name>     # e.g. acme

Works on bytes, so line endings stay as they are. Safe to run again after
merging work that still uses the old name. History (archived changes, ADRs)
keeps the old name. Lines that must keep it say "previous name".
"""
import os
import re
import subprocess
import sys

OLD = b"helm"
SKIP_PATHS = re.compile(
    r"^(openspec/changes/archive/|docs/adr/|LICENSE$|scripts/licences/|scripts/rename-product\.py$"
    r"|crates/[^/]+/src/previous_name(_tests)?\.rs$)"
)
# Kept as written: hash inputs and stored proofs that nobody sees (changing one
# would invalidate every saved Undo), other products, and links into history.
KEEP = re.compile(
    rb"[^\n]*previous name[^\n]*"
    rb"|helm-local-(?:stable-entry|undo-owner|undo-cleanup|undo-backup|file-backup|recursive-backup)-v\d"
    rb"|helm-ops-(?:backed-up|preserved)-target-v1|helm-mounted-undo-provider-v1"
    rb"|helm\.favorite-local-target\.v1|helm-directory-sync-v2|user\.helm\.relocation-v1"
    rb"|helm-fixtur|Helm (?:ZIP interoperability|7z reference)"  # inside test archives
    rb"|\.helmignore|overwhelm\w*"
    rb"|(?:adr/)?\d{4}-(?!\d\d-)[a-z0-9-]*helm[a-z0-9-]*\.md|\d{4}-\d\d-\d\d-[a-z0-9-]*helm[a-z0-9-]*"
)


def rename(data: bytes, new: bytes) -> bytes:
    forms = {OLD: new, OLD.title(): new.title(), OLD.upper(): new.upper()}
    pattern = re.compile(b"(" + KEEP.pattern + b")|" + b"|".join(forms))
    return pattern.sub(lambda m: m[0] if m[1] is not None else forms[m[0]], data)


def self_check() -> None:
    cases = {
        b"use helm_core::Helm; HELM_X\r\n": b"use acme_core::Acme; ACME_X\r\n",
        b'b"helm-local-undo-owner-v4\\0"': b'b"helm-local-undo-owner-v4\\0"',
        b'"\\nhelm" .helmignore overwhelming': b'"\\nacme" .helmignore overwhelming',
        b'"night-helm", // previous name\nhelm': b'"night-helm", // previous name\nacme',
        b"docs/adr/0012-helm-tui.md helm-tui": b"docs/adr/0012-helm-tui.md acme-tui",
    }
    for before, after in cases.items():
        assert rename(before, b"acme") == after, (before, rename(before, b"acme"))


def main() -> None:
    self_check()
    new = sys.argv[1].lower().encode()
    if not re.fullmatch(rb"[a-z][a-z0-9]*", new):
        sys.exit("the new name must be one lower-case word")
    listed = subprocess.check_output(["git", "ls-files", "-z"]).decode().split("\0")
    files = [p for p in listed if p and os.path.isfile(p) and not SKIP_PATHS.match(p)]
    changed = 0
    for path in files:
        with open(path, "rb") as f:
            before = f.read()
        if b"\0" in before:
            continue
        after = rename(before, new)
        if after != before:
            with open(path, "wb") as f:
                f.write(after)
            changed += 1

    # Whole folders move when the new one does not exist yet, so untracked
    # contents (node_modules) move along; otherwise file by file.
    moved = 0
    for path in files:
        target = rename(path.encode(), new).decode()
        old_parts, new_parts = path.split("/"), target.split("/")
        for i, (was, now) in enumerate(zip(old_parts, new_parts)):
            source, dest = "/".join(new_parts[:i] + [was]), "/".join(new_parts[: i + 1])
            if was != now and os.path.exists(source) and not os.path.exists(dest):
                os.rename(source, dest)
                moved += 1
        if target != path and os.path.exists(path):
            if os.path.exists(target):
                sys.exit(f"both {path} and {target} exist")
            os.makedirs(os.path.dirname(target), exist_ok=True)
            os.rename(path, target)
            moved += 1
    print(f"{changed} files changed, {moved} paths renamed")


if __name__ == "__main__":
    main()
