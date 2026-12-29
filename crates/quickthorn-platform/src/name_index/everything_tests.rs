use super::{everything_wire::decode_reply, IndexError, QueryEnd};

const HEADER_BYTES: usize = 20;
const ITEM_BYTES: usize = 8;
const FIRST_PATH: &str = concat!(r"C:\work\", "\u{00f1}\u{1f600}.txt");
const SECOND_PATH: &str = r"\\server\share\another.txt";

fn put_dword(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

/// Build a QUERY2W reply with only the full-path-and-name field requested.
fn fixture(paths: &[&str]) -> Vec<u8> {
    let count = paths.len() as u32;
    let mut bytes = vec![0; HEADER_BYTES + ITEM_BYTES * paths.len()];
    put_dword(&mut bytes, 0, count);
    put_dword(&mut bytes, 4, count);
    put_dword(&mut bytes, 12, 4);
    put_dword(&mut bytes, 16, 1);
    for (i, path) in paths.iter().enumerate() {
        let data_offset = bytes.len() as u32;
        put_dword(&mut bytes, HEADER_BYTES + i * ITEM_BYTES + 4, data_offset);
        let wide: Vec<_> = path.encode_utf16().collect();
        bytes.extend((wide.len() as u32).to_le_bytes());
        for unit in wide.into_iter().chain([0]) {
            bytes.extend(unit.to_le_bytes());
        }
    }
    bytes
}

fn read(bytes: &[u8], limit: usize) -> Result<(Vec<Vec<u16>>, QueryEnd), IndexError> {
    let reply = decode_reply(bytes, limit)?;
    let paths = reply.paths().collect::<Result<Vec<_>, _>>()?;
    Ok((paths, reply.end()))
}

#[test]
fn decodes_unicode_absolute_paths_and_exhaustion_at_the_exact_limit() {
    let paths = [FIRST_PATH, SECOND_PATH];
    let expected = paths.map(|path| path.encode_utf16().collect::<Vec<_>>());
    assert_eq!(
        read(&fixture(&paths), paths.len()).unwrap(),
        (expected.to_vec(), QueryEnd::Exhausted)
    );
    assert_eq!(
        read(&fixture(&[]), 0).unwrap(),
        (Vec::new(), QueryEnd::Exhausted)
    );
}

#[test]
fn extra_record_marks_limit_and_is_not_delivered() {
    let paths = [FIRST_PATH, SECOND_PATH];
    let limit = paths.len() - 1;
    let expected = paths[..limit]
        .iter()
        .map(|path| path.encode_utf16().collect())
        .collect();
    assert_eq!(
        read(&fixture(&paths), limit).unwrap(),
        (expected, QueryEnd::LimitReached)
    );
}

fn invalid(bytes: &[u8]) {
    assert!(
        matches!(read(bytes, 2), Err(IndexError::InvalidOutput(_))),
        "accepted invalid QUERY2W bytes: {bytes:?}"
    );
}

#[test]
fn rejects_truncated_header_item_and_path() {
    let bytes = fixture(&[FIRST_PATH]);
    for length in [
        HEADER_BYTES - 1,
        HEADER_BYTES + ITEM_BYTES - 1,
        bytes.len() - 1,
    ] {
        invalid(&bytes[..length]);
    }
}

#[test]
fn rejects_inconsistent_header_and_path_offsets() {
    for (field, value) in [
        (0, 0),                                  // total smaller than returned count
        (8, 1),                                  // unrequested start offset
        (12, 1),                                 // reply contains a basename instead of a full path
        (HEADER_BYTES + 4, HEADER_BYTES as u32), // path overlaps item table
        (HEADER_BYTES + 4, u32::MAX),            // path offset outside the reply
    ] {
        let mut bytes = fixture(&[FIRST_PATH]);
        put_dword(&mut bytes, field, value);
        invalid(&bytes);
    }
    invalid(&fixture(&[
        FIRST_PATH,
        SECOND_PATH,
        FIRST_PATH,
        SECOND_PATH,
    ]));
}

#[test]
fn rejects_bad_path_length_terminator_and_relative_paths() {
    let mut bytes = fixture(&[FIRST_PATH]);
    put_dword(&mut bytes, HEADER_BYTES + ITEM_BYTES, u32::MAX);
    invalid(&bytes);

    let mut bytes = fixture(&[FIRST_PATH]);
    *bytes.last_mut().unwrap() = 1;
    invalid(&bytes);

    for path in [
        r"C:relative.txt",
        r"\rooted.txt",
        r"\\server",
        "C:\\nul\0.txt",
    ] {
        invalid(&fixture(&[path]));
    }
}
