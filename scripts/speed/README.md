# Speed comparison with other file tools

Times Quickthorn (core and desktop) against command-line tools and other file managers, on the same files.
The latest results: [docs/reports/speed-comparison-2026-12-24.html](../../docs/reports/speed-comparison-2026-12-24.html).
Windows only. Needs Python 3.12 with `pywin32`, Node, 7-Zip, 8 GB free on the measured drive,
and `npm ci` done in `apps/quickthorn-desktop/frontend` (it brings `playwright-core`).

```sh
cd scripts/speed
python setup.py                       # once: fetch the other tools (hash-checked) and make the test files
npm --prefix ../../apps/quickthorn-desktop/frontend run build
cargo build --release -p quickthorn-cli
cargo build --release -p quickthorn-desktop --features tauri/custom-protocol
python measure.py copy-tree quickthorn 3    # one job, only Quickthorn, 3 rounds (about a minute)
python measure.py all                 # everything, about 3 hours on a quiet computer
python verify.py                      # are the copies identical, and does the disk agree with the times?
python report.py results.jsonl --before ../../docs/reports/speed-data/2026-12-24.jsonl
python report.py results.jsonl --page out.html notes.html
```

`measure.py` without arguments lists the jobs. Results are added to `%LOCALAPPDATA%\quickthorn-speed\results.jsonl`;
set `QUICKTHORN_SPEED_OUT` for another file. Other settings:

| Variable | Default | Meaning |
| --- | --- | --- |
| `QUICKTHORN_SPEED_BIN` | `target/release` of this checkout | the Quickthorn programs to measure |
| `QUICKTHORN_SPEED_DATA` | `S:/hb` | test files, on the drive to measure |
| `QUICKTHORN_SPEED_WORK` | `%LOCALAPPDATA%\quickthorn-speed` | tools, settings, results; must be on another drive than the test files |
| `NOWAIT=1` | off | do not wait for a quiet computer; only to try out the script, never for real numbers |

## Finding out where the app's time goes

`desk.mjs` drives a real Quickthorn window; `Desk` in `quickthorn.py` starts it. Besides the measured
jobs it knows `dist` (show a frontend built with `vite build --outDir <folder>` in the running app, so a change
can be tried without building the app) and `cpu` (record a CPU profile, for Chrome's developer tools).

## How it keeps the numbers honest

- Each run waits until the computer is under 20% busy, and is repeated when something else was busy right after it.
- `turn.py` gives a measurement the computer to itself; up to two builds share it. Start heavy work as `python scripts/speed/turn.py cargo ...`
  while anybody measures.
- File jobs get fresh files, tools run in random order, and a time counts only when the result is complete.
- Every program runs with its own settings folder. Your Quickthorn and Total Commander settings are not touched.
- Tests move and delete only inside `run` below the test folder. They clear only their own items from the Recycle Bin.

Do not use the mouse or keyboard while the other file managers are measured: they open real windows.
TeraCopy writes its settings to `%APPDATA%\TeraCopy` no matter what; delete that folder afterwards if you do not use it.
FastCopy and TeraCopy are free for home use only. Total Commander is a trial.
