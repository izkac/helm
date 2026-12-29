"""Verify captured source bytes without opening personal configuration files."""
from pathlib import Path
import hashlib
import json
import xml.etree.ElementTree as ET

root = Path(__file__).resolve().parent
provenance = sorted(root.glob("*.provenance.json"))
assert provenance, "No captured source provenance"
for path in provenance:
    record = json.loads(path.read_text(encoding="utf-8"))
    fixture = root / record["fixture"]
    assert fixture.parent == root, "Fixture must be a sibling"
    data = fixture.read_bytes()
    assert hashlib.sha256(data).hexdigest() == record["fixture_sha256"], fixture.name
    if fixture.suffix == ".xml":
        hotlist = ET.fromstring(data).find("DirectoryHotList")
        assert hotlist is not None
        assert any(row.get("Path") == "cm_Copy" for row in hotlist)
        assert any("%COMMANDER_PATH%" in row.get("Path", "") for row in hotlist)
        assert any(row.get("Target") for row in hotlist)
    elif fixture.suffix == ".bookmarks":
        text = data.decode("utf-8")
        assert "file:///home/fixture/My%20Projects Work stuff\n" in text
        assert "sftp://fixture@dev.example/var/log Server logs\n" in text
        assert "smb://nas.example/projects/src Shared source\n" in text
    elif fixture.name == "tc-10.52-utf16le.ini":
        assert data.startswith(b"\xff\xfe")
        text = data[2:].decode("utf-16-le")
        assert "日本語 Кириллица ĂĽ" in text
        assert "path1=C:\\Windows\\System32" in text
    elif fixture.name == "tc-11.03-ansi-value-utf8.ini":
        assert not data.startswith((b"\xff\xfe", b"\xef\xbb\xbf"))
        value = next(line.split(b"=", 1)[1] for line in data.splitlines() if line.startswith(b"menu1="))
        assert value.startswith(b"\xef\xbb\xbf")
        assert value[3:].decode("utf-8") == "&3 日本語 Кириллица ĂĽ"
    print(f"Verified {fixture.name}")
print(f"Verified {len(provenance)} captured source fixtures")
