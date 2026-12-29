use std::sync::atomic::{AtomicBool, Ordering};

use quickthorn_api::{DiffHexRow, DIFF_HEX_ROW_BYTES};
use quickthorn_vfs::{ReadHandle, VfsError};

pub(super) const CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug)]
pub(super) enum ReadFailure {
    Cancelled,
    Provider { side: usize, error: VfsError },
}

pub(super) fn check_cancel(cancel: &AtomicBool) -> Result<(), ReadFailure> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ReadFailure::Cancelled);
    }
    Ok(())
}

pub(super) fn read(
    side: usize,
    handle: &mut ReadHandle,
    out: &mut [u8],
    cancel: &AtomicBool,
) -> Result<usize, ReadFailure> {
    check_cancel(cancel)?;
    let size = handle
        .read(out)
        .map_err(|error| ReadFailure::Provider { side, error })?;
    check_cancel(cancel)?;
    Ok(size)
}

// Providers can return different short reads. Fill both chunks to the same
// boundary (or EOF) before comparing corresponding positions.
fn fill(
    side: usize,
    handle: &mut ReadHandle,
    out: &mut [u8],
    cancel: &AtomicBool,
) -> Result<usize, ReadFailure> {
    let mut filled = 0;
    while filled < out.len() {
        let n = read(side, handle, &mut out[filled..], cancel)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn differing<'a>(left: &'a [u8], right: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    (0..left.len().max(right.len())).filter(|&index| left.get(index) != right.get(index))
}

pub(super) struct BinarySummary {
    pub sizes: [u64; 2],
    pub different_bytes: u64,
}

pub(super) fn binary_scan(
    [mut left, mut right]: [ReadHandle; 2],
    cancel: &AtomicBool,
    mut progress: impl FnMut([u64; 2]),
) -> Result<BinarySummary, ReadFailure> {
    let mut sizes = [0; 2];
    let mut different_bytes = 0;
    let mut buffers = [vec![0; CHUNK_BYTES], vec![0; CHUNK_BYTES]];
    let [a, b] = &mut buffers;
    let mut eof = [false; 2];
    loop {
        let n = if eof[0] {
            0
        } else {
            fill(0, &mut left, a, cancel)?
        };
        let m = if eof[1] {
            0
        } else {
            fill(1, &mut right, b, cancel)?
        };
        if n == 0 && m == 0 {
            return Ok(BinarySummary {
                sizes,
                different_bytes,
            });
        }
        eof = [n < CHUNK_BYTES, m < CHUNK_BYTES];
        sizes[0] += n as u64;
        sizes[1] += m as u64;
        different_bytes += differing(&a[..n], &b[..m]).count() as u64;
        progress(sizes);
    }
}

pub(super) fn binary_window(
    mut pair: [ReadHandle; 2],
    offset: u64,
    len: u32,
    cancel: &AtomicBool,
) -> Result<Vec<DiffHexRow>, ReadFailure> {
    let mut skip = vec![0; CHUNK_BYTES];
    let mut data = [
        vec![0; len as usize * DIFF_HEX_ROW_BYTES],
        vec![0; len as usize * DIFF_HEX_ROW_BYTES],
    ];
    for (side, (handle, bytes)) in pair.iter_mut().zip(&mut data).enumerate() {
        let mut remaining = offset;
        while remaining > 0 {
            let want = remaining.min(CHUNK_BYTES as u64) as usize;
            let n = read(side, handle, &mut skip[..want], cancel)?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;
        }
        let n = if remaining == 0 {
            fill(side, handle, bytes, cancel)?
        } else {
            0
        };
        bytes.truncate(n);
    }
    let [left, right] = &data;
    Ok((0..left.len().max(right.len()))
        .step_by(DIFF_HEX_ROW_BYTES)
        .map(|index| {
            let range = index..index + DIFF_HEX_ROW_BYTES;
            let left = &left[range.start.min(left.len())..range.end.min(left.len())];
            let right = &right[range.start.min(right.len())..range.end.min(right.len())];
            let offset = offset + index as u64;
            DiffHexRow {
                offset,
                left: left.to_vec(),
                right: right.to_vec(),
                different_offsets: differing(left, right).map(|i| offset + i as u64).collect(),
            }
        })
        .collect())
}
