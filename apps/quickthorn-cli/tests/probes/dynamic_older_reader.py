"""Actual older-reader probe. No build, downloads, optional skips, or inferred provenance.

Run with explicit --current-cli and --older-cli executable paths. The older
executable receives only workspace arguments supported by the preserved v3 CLI.
The output is a sanitized observed transcript, not the coordinator's e2e manifest.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib


def sha(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--current-cli', required=True, type=Path)
    parser.add_argument('--older-cli', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    current, older = args.current_cli.resolve(strict=True), args.older_cli.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix='quickthorn-dynamic-older-') as scratch:
        base = Path(scratch)
        root, stores = base / 'root', base / 'stores'
        root.mkdir()
        (base / 'temp').mkdir()
        stores.mkdir()
        (base / 'drives.json').write_text('[]')
        env = {k: os.environ[k] for k in ('SystemRoot', 'PATH') if k in os.environ}
        env.update({k: str(stores) for k in ('HOME', 'USERPROFILE', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'LOCALAPPDATA', 'APPDATA')})
        env['CLI_DYNAMIC_ROOT'] = str(root)
        env.update({k: str(base / 'temp') for k in ('TEMP', 'TMP', 'TMPDIR')})
        common = ['workspace', '--root', str(root), '--no-auto-reconnect', '--fake-credentials', '--drives-fixture', str(base / 'drives.json')]
        for flag, file in [('--hotlist-store', 'hotlist.toml'), ('--session-store', 'session.toml'), ('--settings-store', 'settings.toml'), ('--connections-store', 'connections.toml'), ('--suggestions-store', 'suggestions.toml'), ('--saved-searches-store', 'searches.json')]:
            common.extend([flag, str(stores / file)])

        def run(binary, extra, stdin):
            proc = subprocess.run([str(binary), *common, *extra], input=stdin, text=True, encoding='utf-8', capture_output=True, timeout=30, cwd=root, env=env)
            return {'argv': ['<current-cli>' if binary == current else '<older-cli>', *common, *extra], 'stdin': stdin, 'exit': proc.returncode, 'stdout': proc.stdout, 'stderr': proc.stderr}

        record = {'id': '', 'name': 'Actual CLI v4 writer', 'target': {'kind': 'template', 'template': '{env:CLI_DYNAMIC_ROOT}/{yyyy}'}}
        # Start at v2 and raise it through the real writer, so the old reader must
        # preserve both the current document and an existing rollback backup.
        writer = run(current, ['--fixed-local-date', '2040-02-29'], 'input-add null\ninput-add ' + json.dumps({'record': record}) + '\nquery-api {"Hotlist":{"len":20}}\nquit\n')
        assert writer['exit'] == 0, writer
        document = stores / 'hotlist.toml'
        raw = document.read_bytes()
        assert tomllib.loads(raw.decode())['version'] == 4
        results = [json.loads(line.removeprefix('result: ')) for line in writer['stdout'].splitlines() if line.startswith('result: ')]
        assert any(row['target'] == record['target'] for row in results[-1]['Hotlist']['entries'])
        backup = stores / 'hotlist.toml.v2.bak'
        assert tomllib.loads(backup.read_text())['version'] == 2
        before = {p.name: p.read_bytes() for p in stores.glob('hotlist.toml*') if p.is_file()}
        reader = run(older, [], 'query-api {"Hotlist":{"len":20}}\nquit\n')
        after = {p.name: p.read_bytes() for p in stores.glob('hotlist.toml*') if p.is_file()}
        expected = 'HotlistUnsupportedVersion `4`: hotlist file declares unsupported version 4 (this build supports version 3)'
        refusal = reader['exit'] == 1 and reader['stderr'].startswith(expected)
        report = {'probe': 'task5.4-actual-older-reader', 'binary_sha256': sha(older.read_bytes()), 'binary_bytes': older.stat().st_size,
                  'binary_source_revision': None, 'source_limit': 'Explicit reader executable argument; source revision is not established by this probe.',
                  'declared_store_version': 4, 'observed_supported_version': 3 if refusal else None,
                  'writer': writer, 'reader': reader, 'files_before': {k: sha(v) for k, v in before.items()}, 'files_after': {k: sha(v) for k, v in after.items()},
                  'store_unchanged': after.get(document.name) == raw, 'all_existing_backup_bytes_unchanged': before == after,
                  'no_extra_backup': set(before) == set(after), 'passed': refusal and before == after}
        # Remove native paths, VPath paths and native-segment prefixes from the
        # transcript while retaining all target-relative domain information.
        text = json.dumps(report, indent=2, ensure_ascii=True)
        vparts = list(base.parts)
        if os.name == 'nt':
            vparts[0] = base.drive.rstrip(':')
        vp = '/' + '/'.join(vparts).lstrip('/')
        segment_prefix = ','.join(json.dumps({'kind': 'text', 'value': p}, separators=(',', ':')) for p in vparts)
        for prefix, replacement in [(str(base), '<fixture>'), (vp, '<fixture>'), (segment_prefix, '{"kind":"text","value":"<fixture>"}')]:
            for _ in range(3):
                text = text.replace(prefix, replacement)
                prefix = json.dumps(prefix)[1:-1]
                replacement = json.dumps(replacement)[1:-1]
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(text + '\n', encoding='utf-8')
        print(f'writer exit={writer["exit"]}; reader exit={reader["exit"]}; exact version refusal={refusal}; store/backups unchanged={before == after}; passed={report["passed"]}')
        assert report['passed'], 'Actual old-reader version/byte guard failed; inspect sanitized output'


if __name__ == '__main__':
    main()
