"""Compare quickthorn-cli's paged Windows listing with an independent scandir manifest."""

import argparse
import json
import os
from itertools import islice, zip_longest
from pathlib import Path
import subprocess
import tempfile


PAGE = 100_000


def manifest(directory):
    entries = {}
    with os.scandir(directory) as scan:
        for entry in scan:
            stat = entry.stat(follow_symlinks=False)
            folder = entry.is_dir(follow_symlinks=False)
            # Window.is_dir maps to folder; ignore directory sizes. Quickthorn stores
            # whole UTC epoch seconds, or null for a pre-epoch timestamp.
            seconds = stat.st_mtime_ns // 1_000_000_000
            entries[entry.name] = (folder, None if folder else stat.st_size,
                                   seconds if seconds >= 0 else None)
    return entries


def output(args, directives=None):
    run = subprocess.run(args, input=directives, capture_output=True,
                         encoding="utf-8")
    if run.returncode:
        raise ValueError(f"{args[1]} exited {run.returncode}: {run.stderr.strip()}")
    return run.stdout


def ls_names(exe, directory, expected_count):
    names = []
    while len(names) <= expected_count:
        page = output([exe, "ls", directory, "--offset", str(len(names)),
                       "--len", str(PAGE)])
        if not page:
            break
        names.extend(page.removesuffix("\n").split("\n"))
    return names


def metadata(exe, directory, count, temp):
    # ls prints only names. Query its underlying ListWindow through a fresh
    # workspace (initial left tab 0); skip the synthetic parent at non-roots.
    chunk = 10_000
    queries = [{"ListWindow": {"tab": 0, "offset": start, "len": chunk}}
               for start in range(0, count + 1, chunk)]
    directives = "wait\n" + "".join("query-api " + json.dumps(q) + "\n" for q in queries)
    args = [exe, "workspace", "--root", directory, "--no-auto-reconnect",
            "--session-store", temp / "session.toml", "--settings-store", temp / "settings.toml",
            "--suggestions-store", temp / "suggestions.toml"]
    lines = output(args, directives).removesuffix("\n").split("\n")
    if len(lines) != len(queries):
        raise ValueError(f"expected {len(queries)} ListWindow responses, got {len(lines)}")
    for line in lines:
        window = json.loads(line.removeprefix("result: "))["Window"]
        if not window["complete"] or window["listing_error"]:
            raise ValueError(f"incomplete listing: {window['listing_error']}")
        if window["total"] != count:
            raise ValueError(f"workspace total {window['total']} differs from scandir count {count}")
        for row in window["rows"]:
            if not row["is_parent"]:
                folder = row["is_dir"]
                yield row["name"], (folder, None if folder else row["size"], row["mtime"])


def differences(exe, directory, entries, names, temp):
    seen = set()
    file_seen = False
    for name in names:
        if name in seen:
            yield f"duplicate ls name {name!r}"
        seen.add(name)
        if name not in entries:
            yield f"unexpected ls name {name!r}"
        elif not entries[name][0]:
            file_seen = True
        elif file_seen:
            yield f"directory {name!r} follows a file"
    for name in entries.keys() - seen:
        yield f"missing ls name {name!r}"
    for name, row in zip_longest(names, metadata(exe, directory, len(entries), temp)):
        if row is None or name != row[0]:
            yield f"ls name {name!r} differs from workspace row {row!r}"
        elif entries.get(name) != row[1]:
            yield f"{name!r}: workspace {row[1]!r}, scandir {entries.get(name)!r}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", required=True, type=Path)
    parser.add_argument("--dir", required=True, type=Path)
    parser.add_argument("--baseline-exe", type=Path)
    args = parser.parse_args()
    entries = manifest(args.dir)
    first = None
    for exe in filter(None, (args.exe, args.baseline_exe)):
        names = ls_names(exe.resolve(), args.dir, len(entries))
        with tempfile.TemporaryDirectory(dir=Path(__file__).resolve().parents[3] / "target") as temp:
            errors = list(islice(differences(exe.resolve(), args.dir, entries, names, Path(temp)), 10))
        if first is not None and not errors:
            errors = list(islice((f"branch {a!r}, baseline {b!r}" for a, b in
                                  zip_longest(first, names) if a != b), 10))
        if errors:
            raise ValueError("\n".join(errors))
        first = names
    print(f"PASS entries={len(entries)} folders_first={sum(row[0] for row in entries.values())}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError) as error:
        print("FAIL", str(error), sep="\n")
        raise SystemExit(1)
