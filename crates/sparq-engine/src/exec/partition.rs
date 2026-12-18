//! Stable row partitions for hash joins and DISTINCT.
use super::*;
use rayon::prelude::*;

// Offsets fit in a u16 even when the full input needs usize indices.
const BLOCK: usize = u16::MAX as usize + 1;

pub(super) struct RowPartitions {
    blocks: Vec<[Vec<u16>; JOIN_PARTS]>,
}

impl RowPartitions {
    pub(super) fn new(rows: &[Row], partition: impl Fn(&Row) -> usize + Sync) -> Self {
        // Indexed collection preserves block order regardless of worker scheduling.
        let blocks = rows
            .par_chunks(BLOCK)
            .map(|block| {
                let mut parts =
                    std::array::from_fn(|_| Vec::with_capacity(block.len() / JOIN_PARTS));
                for (offset, row) in block.iter().enumerate() {
                    parts[partition(row)].push(offset as u16);
                }
                parts
            })
            .collect();
        Self { blocks }
    }

    pub(super) fn indices(&self, part: usize) -> impl Iterator<Item = usize> + '_ {
        self.blocks
            .iter()
            .enumerate()
            .flat_map(move |(block, parts)| {
                parts[part]
                    .iter()
                    .map(move |&offset| block * BLOCK + usize::from(offset))
            })
    }
}
