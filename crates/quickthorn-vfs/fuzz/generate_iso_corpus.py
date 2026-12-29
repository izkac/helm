"""Generate the small ISO 9660 and Joliet images shared by fuzz and product tests."""

from pathlib import Path

SECTOR = 2048
SECTORS = 32


def both(value, width):
    return value.to_bytes(width, "little") + value.to_bytes(width, "big")


def record(name, block, size, flags=0):
    size_on_disk = 33 + len(name) + (len(name) % 2 == 0)
    return (
        bytes([size_on_disk, 0])
        + both(block, 4)
        + both(size, 4)
        + bytes([124, 1, 2, 12, 0, 0, 22])  # 2024-01-02 12:00 at UTC+05:30
        + bytes([flags, 0, 0])
        + both(1, 2)
        + bytes([len(name)])
        + name
        + bytes(len(name) % 2 == 0)
    )


def descriptor(kind, ident=b"CD001"):
    sector = bytearray(SECTOR)
    sector[:7] = bytes([kind]) + ident + b"\x01"
    return sector


def image(joliet=False, udf=False):
    data = bytearray(SECTOR * SECTORS)

    def put(block, content):
        start = block * SECTOR
        data[start:start + len(content)] = content

    def tree(volume_sector, root, nested, path_l, path_m, wide):
        def name(primary, supplementary):
            return supplementary.encode("utf-16-be") if wide else primary.encode("ascii")

        directory = name("DOCS", "D\u00f6kumente")
        file_name = name("README.TXT;1", "Read me first.txt")
        split_name = name("SPLIT.BIN;1", "Split.bin")
        hidden_name = name("HIDDEN.TXT;1", "Hidden.txt")
        for table_sector, endian in [(path_l, "little"), (path_m, "big")]:
            table = bytearray()
            for ident, block in [(b"\x00", root), (directory, nested)]:
                table += bytes([len(ident), 0])
                table += block.to_bytes(4, endian) + (1).to_bytes(2, endian)
                table += ident + bytes(len(ident) % 2)
            put(table_sector, table)

        volume = descriptor(2 if wide else 1)
        volume[8:72] = ("QUICKTHORN".ljust(32) * 2).encode("ascii")
        if wide:
            volume[8:72] = ("QUICKTHORN".ljust(16) * 2).encode("utf-16-be")
            volume[88:91] = b"%/E"
        volume[80:88] = both(SECTORS, 4)
        volume[120:128] = both(1, 2) * 2
        volume[128:132] = both(SECTOR, 2)
        volume[132:140] = both(len(table), 4)
        volume[140:144] = path_l.to_bytes(4, "little")
        volume[148:152] = path_m.to_bytes(4, "big")
        volume[156:190] = record(b"\x00", root, SECTOR, 2)
        volume[881] = 1
        put(volume_sector, volume)
        put(root, b"".join([
            record(b"\x00", root, SECTOR, 2),
            record(b"\x01", root, SECTOR, 2),
            record(directory, nested, SECTOR, 2),
            record(hidden_name, 27, 4, 1),
            record(file_name, 28, len(b"hello from ISO\n")),
            record(split_name, 29, SECTOR, 128),
            record(split_name, 31, 4),
        ]))
        put(nested, b"".join([
            record(b"\x00", nested, SECTOR, 2),
            record(b"\x01", root, SECTOR, 2),
            record(file_name, 28, len(b"hello from ISO\n")),
        ]))

    if udf:
        tree(16, 23, 24, 25, 26, False)
    else:
        tree(16, 19, 20, 21, 22, False)
    if joliet:
        tree(17, 23, 24, 25, 26, True)
    end = 17 + joliet
    put(end, descriptor(255))
    if udf:
        for index, ident in enumerate([b"BEA01", b"NSR02", b"TEA01"], end + 1):
            put(index, descriptor(0, ident))
    put(27, b"hide")
    put(28, b"hello from ISO\n")
    put(29, b"A" * SECTOR)
    put(31, b"tail")
    return data


def main():
    directory = Path(__file__).parent / "corpus" / "iso_list"
    directory.mkdir(parents=True, exist_ok=True)
    primary = image()
    joliet = image(joliet=True)
    bridge = image(udf=True)
    # A version 2 descriptor can coexist with the primary directory tree.
    enhanced = primary.copy()
    enhanced[18 * SECTOR:19 * SECTOR] = enhanced[17 * SECTOR:18 * SECTOR]
    enhanced[17 * SECTOR:18 * SECTOR] = enhanced[16 * SECTOR:17 * SECTOR]
    enhanced[17 * SECTOR] = 2
    enhanced[17 * SECTOR + 6] = 2
    enhanced[17 * SECTOR + 881] = 2
    # Force a child directory to alias the root extent.
    child_extent = 19 * SECTOR + 2 * len(record(b"\0", 0, 0)) + 2
    loop = primary.copy()
    loop[child_extent:child_extent + 8] = both(19, 4)
    bad_length = primary.copy()
    bad_length[19 * SECTOR] = 20
    for name, data in [
        ("primary", primary), ("joliet", joliet), ("udf_bridge", bridge), ("enhanced", enhanced),
        ("loop", loop), ("bad_record_length", bad_length), ("truncated", primary[:16 * SECTOR + 6]),
    ]:
        path = directory / name
        if not path.exists() or path.read_bytes() != data:
            path.write_bytes(data)


if __name__ == "__main__":
    main()
