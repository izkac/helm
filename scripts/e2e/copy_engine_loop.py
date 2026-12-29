#!/usr/bin/env python3
"""copy-engine-throughput product loop against the real `quickthorn-cli` release binary.

Every mode builds its own tree under a fresh temp root, drives the real
binary on real disk, prints the one line its `e2e.json` step matches, exits
non-zero with a clear message on any violated assertion, and removes its temp
root on the way out.

    python scripts/e2e/copy_engine_loop.py copy         --files 20000
    python scripts/e2e/copy_engine_loop.py control      --files 20000
    python scripts/e2e/copy_engine_loop.py kill-recover --files 5000
    python scripts/e2e/copy_engine_loop.py delete       --files 20000

Build first: `cargo build --release -p quickthorn-cli --features dev-fixtures`.

Why `control` uses the workspace session and two processes
----------------------------------------------------------
The queue is not a daemon (docs/running-quickthorn.md, "The operation queue"): a job
runs only in the process that submitted it, so `quickthorn-cli queue pause|resume`
from a second process cannot reach a copy another process is running. The one
long-lived, in-process control surface the CLI has is `quickthorn-cli workspace`,
whose `command <JSON>` directive dispatches `PauseJob` / `CancelJob` to the
live engine. That directive settles the queue afterwards and ends the session
when a job stops anywhere but Completed — so a pause is the last thing the
first session does. The loop is therefore:

1. session 1: `exec-nowait file.copy`, poll `Jobs` until items are finishing,
   `command PauseJob`, time until the live job reports Paused (the session
   says `ended Paused` and exits). The paused job is journalled, unfinished.
2. session 2 reopens the same queue: the job is back, still short of done, and
   does not move while the live engine holds it. That stationarity check proves
   a *recovered* job waits for an explicit resume (ADR-0024), not that a live
   paused worker holds still — session 1 has exited by then. Likewise the
   resume is the recovery path (`exec-nowait queue.resume_recovered`), not a
   live `ResumeJob`; progress advancing is the resume. Mid-run
   `command CancelJob`, time until it reports Cancelled.
3. no `.quickthorn-staging.*` artefact is left anywhere under the destination.

Pause and cancel must each take effect within `LATENCY_LIMIT_MS` of the command
being sent (the operation-engine spec bounds it to one chunk; the limit is
generous so a loaded host does not flake, yet a stuck job fails).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from collections import deque
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
BINARY = REPO / "target" / "release" / ("quickthorn-cli.exe" if os.name == "nt" else "quickthorn-cli")
STAGING_PREFIX = ".quickthorn-staging."
MAX_FILE_BYTES = 16 * 1024
SUBDIRS = 8
HASH_SAMPLE = 200
POLL_S = 0.005


class LoopError(Exception):
    """An assertion the product loop makes did not hold."""


def fail(message: str) -> None:
    raise LoopError(message)


# ------------------------------------------------------------------ fixture


def file_content(index: int) -> bytes:
    """Deterministic, distinct bytes per file; sizes vary from 1 B to 16 KiB."""
    rng = random.Random(index * 7919 + 17)
    size = 1 + rng.randrange(MAX_FILE_BYTES)
    seed = hashlib.sha256(f"quickthorn-copy-engine-{index}".encode()).digest()
    return (seed * (size // len(seed) + 1))[:size]


def relative_name(index: int) -> str:
    # A few subdirectories, one level deep, plus files at the top level.
    bucket = index % (SUBDIRS + 1)
    name = f"f{index:06d}.bin"
    return name if bucket == SUBDIRS else f"d{bucket}/{name}"


def build_tree(root: Path, files: int) -> dict[str, int]:
    """Create the source tree; answer `{relative posix path: size}`."""
    root.mkdir(parents=True)
    for bucket in range(SUBDIRS):
        (root / f"d{bucket}").mkdir()
    sizes: dict[str, int] = {}
    for index in range(files):
        rel = relative_name(index)
        data = file_content(index)
        (root / rel).write_bytes(data)
        sizes[rel] = len(data)
    return sizes


def walk_files(root: Path) -> dict[str, int]:
    """Every regular file under `root` as `{relative posix path: size}`."""
    found: dict[str, int] = {}
    if not root.exists():
        return found
    for dirpath, _dirs, names in os.walk(root):
        for name in names:
            path = Path(dirpath) / name
            found[path.relative_to(root).as_posix()] = path.stat().st_size
    return found


def staging_orphans(root: Path) -> list[str]:
    orphans = []
    if not root.exists():
        return orphans
    for dirpath, dirs, names in os.walk(root):
        for name in list(dirs) + names:
            if name.startswith(STAGING_PREFIX):
                orphans.append(str(Path(dirpath) / name))
    return orphans


def assert_exact_copy(source: dict[str, int], dest_root: Path, files: int) -> None:
    """Exact membership, byte sizes, and a deterministic content-hash sample."""
    landed = walk_files(dest_root)
    missing = sorted(set(source) - set(landed))
    extra = sorted(set(landed) - set(source))
    if missing or extra:
        fail(
            f"destination membership differs: {len(missing)} missing "
            f"(e.g. {missing[:3]}), {len(extra)} unexpected (e.g. {extra[:3]})"
        )
    wrong = [rel for rel, size in source.items() if landed[rel] != size]
    if wrong:
        fail(f"{len(wrong)} files have the wrong size, e.g. {wrong[:3]}")
    rng = random.Random(files)
    for index in rng.sample(range(files), min(HASH_SAMPLE, files)):
        rel = relative_name(index)
        expected = hashlib.sha256(file_content(index)).hexdigest()
        actual = hashlib.sha256((dest_root / rel).read_bytes()).hexdigest()
        if actual != expected:
            fail(f"content hash differs for {rel}")


# -------------------------------------------------------------- processes


def require_binary() -> None:
    if not BINARY.is_file():
        fail(
            f"{BINARY} not found — build it first: "
            "cargo build --release -p quickthorn-cli --features dev-fixtures"
        )


def run_cli(*args: str, timeout: float = 850) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(BINARY), *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )


def run_cli_ok(*args: str) -> str:
    done = run_cli(*args)
    if done.returncode != 0:
        fail(f"`quickthorn-cli {' '.join(args)}` exited {done.returncode}:\n{done.stdout}")
    return done.stdout


class Session:
    """One `quickthorn-cli workspace` process driven line by line over stdin.

    Every directive is followed by `query path left`, whose `path:` line marks
    the end of that directive's output. stderr is merged into stdout so a
    session-ending refusal is read in order with everything else.
    """

    def __init__(self, root: Path, queue: Path, config: Path) -> None:
        config.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen(
            [
                str(BINARY),
                "workspace",
                "--root",
                str(root),
                "--queue",
                str(queue),
                "--settings-store",
                str(config / "settings.toml"),
                "--session-store",
                str(config / "session.toml"),
                "--connections-store",
                str(config / "connections.toml"),
                "--hotlist-store",
                str(config / "hotlist.toml"),
                "--no-auto-reconnect",
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
        self.lines: deque[str | None] = deque()
        self.cond = threading.Condition()
        self.reader = threading.Thread(target=self._pump, daemon=True)
        self.reader.start()

    def _pump(self) -> None:
        assert self.proc.stdout is not None
        for line in self.proc.stdout:
            with self.cond:
                self.lines.append(line.rstrip("\r\n"))
                self.cond.notify_all()
        with self.cond:
            self.lines.append(None)
            self.cond.notify_all()

    def _next_line(self, deadline: float) -> str | None:
        with self.cond:
            while not self.lines:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    fail("timed out waiting for the workspace session to answer")
                self.cond.wait(remaining)
            return self.lines.popleft()

    def send(self, directive: str, timeout: float = 300) -> list[str]:
        """Send one directive; answer its output lines. Fails if the session ends."""
        lines, ended = self.send_until_end(directive, timeout)
        if ended:
            fail(f"workspace session ended on `{directive}`:\n" + "\n".join(lines))
        return lines

    def send_until_end(self, directive: str, timeout: float = 300) -> tuple[list[str], bool]:
        """Send one directive; answer `(lines, session_ended)`."""
        assert self.proc.stdin is not None
        try:
            self.proc.stdin.write(directive + "\n" + "query path left\n")
            self.proc.stdin.flush()
        except (BrokenPipeError, OSError):
            return self._drain(time.monotonic() + timeout), True
        deadline = time.monotonic() + timeout
        lines: list[str] = []
        while True:
            line = self._next_line(deadline)
            if line is None:
                return lines, True
            if line.startswith("path: "):
                return lines, False
            lines.append(line)

    def _drain(self, deadline: float) -> list[str]:
        lines = []
        while True:
            line = self._next_line(deadline)
            if line is None:
                return lines
            lines.append(line)

    def query(self, query: str) -> dict:
        for line in self.send(f"query-api {query}"):
            if line.startswith("result: "):
                return json.loads(line[len("result: "):])
        fail(f"`query-api {query}` printed no result line")
        raise AssertionError  # unreachable

    def job(self, job: int) -> dict:
        jobs = self.query('{"Jobs":null}')["Jobs"]
        for info in jobs:
            if info["id"] == job:
                return info
        fail(f"job {job} is not in the queue: {jobs}")
        raise AssertionError  # unreachable

    def close(self) -> int:
        if self.proc.poll() is None:
            try:
                assert self.proc.stdin is not None
                self.proc.stdin.close()
            except OSError:
                pass
            try:
                self.proc.wait(timeout=60)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        return self.proc.returncode


# ------------------------------------------------------------------ modes


def mode_copy(files: int, temp: Path) -> str:
    src = temp / "src"
    dst = temp / "dst"
    queue = temp / "queue"
    sizes = build_tree(src, files)
    dst.mkdir()
    queue.mkdir()
    started = time.perf_counter()
    run_cli_ok("copy", "--queue", str(queue), "--wait", str(src), str(dst))
    elapsed = time.perf_counter() - started
    assert_exact_copy(sizes, dst / "src", files)
    orphans = staging_orphans(dst)
    if orphans:
        fail(f"{len(orphans)} staging artefacts left, e.g. {orphans[:3]}")
    files_per_s = int(files / elapsed) if elapsed > 0 else files
    return f"COPY OK files={files} hash_sample=ok files_per_s={files_per_s}"


def open_copy_session(temp: Path, queue: Path) -> Session:
    return Session(temp, queue, temp / "config")


def mode_control(files: int, temp: Path) -> str:
    src = temp / "src"
    dst = temp / "dst"
    queue = temp / "queue"
    build_tree(src, files)
    dst.mkdir()
    queue.mkdir()

    # ---- session 1: submit, let it run, pause it live.
    one = open_copy_session(temp, queue)
    try:
        rows = []
        for line in one.send("query window left"):
            if line.startswith("window: "):
                break
            rows.append(line.split("\t", 1)[0])
        if "src" not in rows:
            fail(f"`src` is not listed at the session root: {rows}")
        one.send(f'exec cursor.to {{"index":{rows.index("src")}}}')
        destination = None
        for line in one.send("query destination right dst"):
            if line.startswith("destination: "):
                destination = line[len("destination: "):]
        if destination is None:
            fail("`query destination right dst` printed no destination")
        one.send(f'exec-nowait file.copy {{"destination":{destination}}}')

        job = None
        deadline = time.monotonic() + 300
        while True:
            jobs = one.query('{"Jobs":null}')["Jobs"]
            if jobs:
                job = jobs[0]["id"]
                progress = jobs[0]["progress"]
                if jobs[0]["state"] != "Running":
                    fail(f"the copy stopped before it could be paused: {jobs[0]}")
                # Past the directory items and well into the file batches,
                # but far from done.
                total = progress["items_total"]
                if total and progress["items_done"] >= min(total // 4, 500):
                    break
            if time.monotonic() > deadline:
                fail("the copy never reported progress")
            time.sleep(POLL_S)

        pause_sent = time.perf_counter()
        lines, ended = one.send_until_end(f'command {{"PauseJob":{{"job":{job}}}}}')
        pause_ms = int((time.perf_counter() - pause_sent) * 1000)
        text = "\n".join(lines)
        if not ended or "ended Paused" not in text:
            fail(f"the live job did not report Paused after PauseJob:\n{text}")
    finally:
        one.close()

    # ---- session 2: the paused job is back, holds still, resumes, cancels.
    two = open_copy_session(temp, queue)
    try:
        held = two.job(job)
        total = held["progress"]["items_total"]
        paused_done = held["progress"]["items_done"]
        if held["state"] != "Queued" or not (0 < paused_done < total):
            fail(
                "the pause did not stop the job mid-run: after reopening, "
                f"state={held['state']} items_done={paused_done} items_total={total}"
            )
        before = len(walk_files(dst))
        time.sleep(0.5)
        still = two.job(job)["progress"]["items_done"]
        after = len(walk_files(dst))
        if still != paused_done or after != before:
            fail(
                f"progress advanced while paused: items {paused_done}->{still}, "
                f"destination files {before}->{after}"
            )

        two.send(f'exec-nowait queue.resume_recovered {{"job":{job}}}')
        deadline = time.monotonic() + 300
        while True:
            info = two.job(job)
            done = info["progress"]["items_done"]
            if info["state"] == "Running" and done > paused_done:
                break
            if info["state"] not in ("Queued", "Running"):
                fail(f"the resumed job stopped before it could be cancelled: {info}")
            if time.monotonic() > deadline:
                fail("the resumed job never advanced")
            time.sleep(POLL_S)
        resumed_done = done
        if resumed_done >= total:
            fail("the resumed job finished before it could be cancelled mid-run")

        cancel_sent = time.perf_counter()
        lines, ended = two.send_until_end(f'command {{"CancelJob":{{"job":{job}}}}}')
        cancel_ms = int((time.perf_counter() - cancel_sent) * 1000)
        text = "\n".join(lines)
        if not ended or "ended Cancelled" not in text:
            fail(f"the live job did not report Cancelled after CancelJob:\n{text}")
    finally:
        two.close()

    for what, took in (("pause", pause_ms), ("cancel", cancel_ms)):
        if took > LATENCY_LIMIT_MS:
            fail(f"{what} took {took} ms to take effect (limit {LATENCY_LIMIT_MS} ms)")
    landed = len(walk_files(dst))
    if landed >= files:
        fail(f"cancel did not take effect mid-run: all {landed} files landed")
    orphans = staging_orphans(dst)
    if orphans:
        fail(f"{len(orphans)} staging artefacts left after cancel, e.g. {orphans[:3]}")
    return (
        f"PAUSE OK within_ms={pause_ms} paused_at={paused_done}/{total} "
        f"RESUME OK resumed_to={resumed_done} "
        f"CANCEL OK within_ms={cancel_ms} orphans=0 landed={landed}"
    )


def in_flight_items(journal: Path) -> set[int]:
    """Item indices the journal shows started (`Started` / `StartedBatch`) but
    not `Finished` — the items a kill can leave published-but-unjournalled."""
    started: set[int] = set()
    finished: set[int] = set()
    try:
        lines = journal.read_text(encoding="utf-8", errors="replace").splitlines()
    except OSError:
        return set()
    for line in lines:
        try:
            record = json.loads(line)
        except ValueError:
            continue  # a torn tail, exactly as replay discards it
        if not isinstance(record, dict):
            continue
        if "StartedBatch" in record:
            started.update(item["index"] for item in record["StartedBatch"]["items"])
        elif "Started" in record:
            started.add(record["Started"]["index"])
        elif "Finished" in record:
            finished.add(record["Finished"]["index"])
    return started - finished


def journal_counts(journal: Path) -> tuple[int, int]:
    try:
        text = journal.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return 0, 0
    return text.count('"StartedBatch"'), text.count('"Finished"')


def identity(path: Path) -> tuple[int, int, int]:
    stat = path.stat()
    return stat.st_ino, stat.st_mtime_ns, stat.st_size


def mode_kill_recover(files: int, temp: Path) -> str:
    src = temp / "src"
    dst = temp / "dst"
    queue = temp / "queue"
    sizes = build_tree(src, files)
    dst.mkdir()
    queue.mkdir()
    journal = queue / "queue.jsonl"

    child = subprocess.Popen(
        [
            str(BINARY),
            "copy",
            "--queue",
            str(queue),
            "--on-conflict",
            "skip",
            "--wait",
            str(src),
            str(dst),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + 300
    try:
        while True:
            batches, finished = journal_counts(journal)
            # Kill inside a later batch: past the directory items and the
            # first full batch, while a batch is still checkpointing.
            if batches >= 2 and finished >= SUBDIRS + 1 + 64 + 8:
                break
            if child.poll() is not None:
                fail(
                    "the copy finished before a batch could be interrupted "
                    f"(StartedBatch={batches}, Finished={finished})"
                )
            if time.monotonic() > deadline:
                fail("the journal never showed a StartedBatch with finished items")
            time.sleep(0.001)
    finally:
        child.kill()  # SIGKILL / TerminateProcess: no graceful shutdown
        child.wait()

    copied = dst / "src"
    before = {}
    for rel in walk_files(copied):
        if not Path(rel).name.startswith(STAGING_PREFIX):
            before[rel] = identity(copied / rel)
    if len(before) >= files:
        fail("the kill landed after every file was published; nothing to recover")

    # The copy was submitted with `--on-conflict skip`, and a resumed job keeps
    # its policy. An item published before the kill but not yet journalled
    # Finished meets its own earlier publication on resume; under `fail` that
    # is a collision (crates/quickthorn-ops/tests/crash.rs says why that is right),
    # under `skip` the resume leaves it alone. Either way it must not be
    # rewritten — which the identity check below is what proves.
    in_flight = in_flight_items(journal)
    report = run_cli_ok("queue", "recover", "--resume", "--queue", str(queue))
    # `settle` reports a clean job's skips as `<job> skipped <n> item(s)`.
    skipped = sum(int(n) for n in re.findall(r"skipped (\d+) item", report))
    # `skip` may only absorb items the kill left in flight (published but not
    # yet journalled Finished). Anything more means the resume re-ran items
    # the journal recorded complete — the defect this mode exists to catch,
    # which `skip` would otherwise hide behind untouched files.
    if skipped > len(in_flight):
        fail(
            f"the resume skipped {skipped} item(s) but only {len(in_flight)} were "
            "in flight at the kill: completed items were re-executed"
        )

    orphans = staging_orphans(dst)
    landed = walk_files(copied)
    missing = sorted(set(sizes) - set(landed))
    redone = sorted(rel for rel, ident in before.items() if identity(copied / rel) != ident)
    if orphans or missing or redone:
        fail(
            f"recovery left orphans={len(orphans)} (e.g. {orphans[:3]}) "
            f"missing={len(missing)} (e.g. {missing[:3]}) "
            f"redone={len(redone)} (e.g. {redone[:3]})"
        )
    assert_exact_copy(sizes, copied, files)
    corrupt = [
        relative_name(index)
        for index in range(files)
        if (copied / relative_name(index)).read_bytes() != file_content(index)
    ]
    if corrupt:
        fail(f"{len(corrupt)} files differ from their source, e.g. {corrupt[:3]}")
    return (
        f"RECOVER OK orphans=0 redone=0 missing=0 "
        f"kept={len(before)} recovered={files - len(before)} skipped_on_resume={skipped}"
    )


def mode_delete(files: int, temp: Path) -> str:
    root = temp / "doomed"
    build_tree(root, files)
    if len(walk_files(root)) != files:
        fail("the delete fixture was not built completely")
    run_cli_ok("delete", str(root), "--recursive", "--yes")
    remaining = len(walk_files(root)) + (1 if root.exists() else 0)
    if remaining:
        fail(f"delete left {remaining} entries (root exists: {root.exists()})")
    return "DELETE OK remaining=0"


MODES = {
    "copy": mode_copy,
    "control": mode_control,
    "kill-recover": mode_kill_recover,
    "delete": mode_delete,
}


LATENCY_LIMIT_MS = 5000


SOAK_FIXTURE = REPO / "target" / "e2e-soak-fixture"


def mode_soak() -> str:
    """The soak copy-tree smoke gate with its fixture on the repository's drive.

    The default fixture location is the system temp directory; on the
    reference Windows host that is C:\\Users\\...\\Temp, where every copy tool
    is slower and Quickthorn pays extra per file (finding F17). Every soak number in
    this change was measured with the fixture beside the repository, so the
    acceptance run measures the same place. The fixture is always removed.
    """
    remove_tree(SOAK_FIXTURE)
    try:
        result = run_cli(
            "soak", "copy-tree", "--profile", "smoke", "--check",
            "--fixture-dir", str(SOAK_FIXTURE),
            timeout=3500,
        )
    finally:
        remove_tree(SOAK_FIXTURE)
    output = (result.stdout or "") + (result.stderr or "")
    print(output, flush=True)
    if result.returncode != 0:
        fail(f"soak copy-tree exited {result.returncode}")
    return "SOAK OK fixture=repo-drive"


def remove_tree(path: Path) -> None:
    for attempt in range(10):
        try:
            shutil.rmtree(path)
            return
        except FileNotFoundError:
            return
        except OSError:
            if attempt == 9:
                print(f"warning: could not remove {path}", file=sys.stderr)
                return
            time.sleep(0.5)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("mode", choices=sorted([*MODES, "soak"]))
    parser.add_argument("--files", type=int)
    args = parser.parse_args()
    if args.mode == "soak":
        try:
            require_binary()
            print(mode_soak(), flush=True)
            return 0
        except LoopError as err:
            print(f"FAIL soak: {err}", file=sys.stderr, flush=True)
            return 1
    if args.files is None or args.files < 100:
        parser.error("--files is required and must be at least 100")

    temp = Path(tempfile.mkdtemp(prefix=f"quickthorn-e2e-{args.mode}-"))
    try:
        require_binary()
        print(MODES[args.mode](args.files, temp), flush=True)
        return 0
    except LoopError as err:
        print(f"FAIL {args.mode}: {err}", file=sys.stderr, flush=True)
        return 1
    finally:
        if os.environ.get("QUICKTHORN_E2E_KEEP_TEMP"):
            print(f"kept temp root {temp}", file=sys.stderr)
        else:
            remove_tree(temp)


if __name__ == "__main__":
    sys.exit(main())
