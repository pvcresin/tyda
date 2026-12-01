//! Byte offsets to line and column locations.

use super::*;

thread_local! {
    static LINE_START_INDEX: std::cell::RefCell<(usize, usize, u64, Vec<u32>)> =
        const { std::cell::RefCell::new((0, 0, 0, Vec::new())) };
}

fn line_index_sample_hash(source: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    source.len().hash(&mut hasher);
    let take = source.len().min(64);
    source[..take].hash(&mut hasher);
    source[source.len() - take..].hash(&mut hasher);
    let mid = source.len() / 2;
    source[mid..(mid + take).min(source.len())].hash(&mut hasher);
    hasher.finish()
}

pub(super) fn offset_to_location(source: &[u8], offset: usize) -> SourceLocation {
    let clamped = offset.min(source.len());
    LINE_START_INDEX.with(|cell| {
        let mut slot = cell.borrow_mut();
        let key = (
            source.as_ptr() as usize,
            source.len(),
            line_index_sample_hash(source),
        );
        if (slot.0, slot.1, slot.2) != key {
            let mut starts: Vec<u32> = Vec::with_capacity(source.len() / 24 + 1);
            starts.push(0);
            for (idx, &byte) in source.iter().enumerate() {
                if byte == b'\n' {
                    starts.push((idx + 1) as u32);
                }
            }
            *slot = (key.0, key.1, key.2, starts);
        }
        let starts = &slot.3;
        let line_idx = starts.partition_point(|&start| start as usize <= clamped) - 1;
        SourceLocation {
            line: (line_idx + 1) as u32,
            column: (clamped - starts[line_idx] as usize) as u32,
        }
    })
}

pub(super) fn offset_to_location_from(
    source: &[u8],
    _base_offset: usize,
    _base_loc: SourceLocation,
    offset: usize,
) -> SourceLocation {
    offset_to_location(source, offset)
}
