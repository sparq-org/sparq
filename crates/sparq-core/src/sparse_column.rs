//! A column that holds a value for only some of its rows.
//!
//! The numeric and temporal caches have one row per dictionary id, and most terms are neither a
//! number nor a date. A [`SparseColumn`] keeps one bit per row, and the values that exist in row
//! order. A lookup reads the row's bit and counts the bits before it, so it needs neither a hash
//! nor a search, and a row without a value is settled by the bit alone.

/// Rows per [`Word`].
const ROWS: usize = u32::BITS as usize;

/// The presence bits of [`ROWS`] rows.
#[derive(Clone, Copy)]
struct Word {
    present: u32,
    /// How many rows before this word have a value: where its own values start.
    before: u32,
}

#[derive(Clone)]
pub(crate) struct SparseColumn<T> {
    words: Vec<Word>,
    values: Vec<T>,
    rows: usize,
}

impl<T> Default for SparseColumn<T> {
    fn default() -> Self {
        Self { words: Vec::new(), values: Vec::new(), rows: 0 }
    }
}

impl<T: Copy> SparseColumn<T> {
    /// The column of `cells`, in row order, with no spare room.
    pub(crate) fn from_cells(cells: impl ExactSizeIterator<Item = Option<T>>) -> Self {
        let words = Vec::with_capacity(cells.len().div_ceil(ROWS));
        let mut column = Self { words, ..Self::default() };
        cells.for_each(|cell| column.push(cell));
        column.values.shrink_to_fit();
        column
    }

    /// Appends the next row.
    pub(crate) fn push(&mut self, cell: Option<T>) {
        let bit = self.rows % ROWS;
        if bit == 0 {
            self.words.push(Word { present: 0, before: self.values.len() as u32 });
        }
        self.rows += 1;
        if let (Some(value), Some(word)) = (cell, self.words.last_mut()) {
            word.present |= 1 << bit;
            self.values.push(value);
        }
    }

    /// The value of a row, `None` when it has none or is past the end.
    #[inline(always)]
    pub(crate) fn get(&self, row: usize) -> Option<T> {
        let word = self.words.get(row / ROWS)?;
        let bit = 1u32 << (row % ROWS);
        if word.present & bit == 0 {
            return None;
        }
        let earlier = (word.present & (bit - 1)).count_ones();
        self.values.get((word.before + earlier) as usize).copied()
    }

    pub(crate) fn rows(&self) -> usize {
        self.rows
    }

    /// The rows that have a value, in order.
    pub(crate) fn present_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.words.iter().enumerate().flat_map(|(at, word)| {
            (0..ROWS).filter(move |bit| word.present >> bit & 1 == 1).map(move |bit| at * ROWS + bit)
        })
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.words.capacity() * std::mem::size_of::<Word>()
            + self.values.capacity() * std::mem::size_of::<T>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few rows around every word edge, with none, some and all of them present.
    fn cells(rows: usize, keep: impl Fn(usize) -> bool) -> Vec<Option<usize>> {
        (0..rows).map(|row| keep(row).then_some(row * 7)).collect()
    }

    fn check(column: &SparseColumn<usize>, cells: &[Option<usize>]) {
        assert_eq!(column.rows(), cells.len());
        for (row, cell) in cells.iter().enumerate() {
            assert_eq!(column.get(row), *cell, "row {row} of {}", cells.len());
        }
        for past in [cells.len(), cells.len() + 1, cells.len() + 100, usize::MAX] {
            assert_eq!(column.get(past), None, "row {past} of {}", cells.len());
        }
        let present: Vec<_> = (0..cells.len()).filter(|&row| cells[row].is_some()).collect();
        assert!(column.present_rows().eq(present));
    }

    #[test]
    fn a_column_returns_the_cells_it_was_made_of() {
        for rows in [0, 1, 31, 32, 33, 63, 64, 65, 200] {
            for keep in [|_| false, |_| true, |row| row % 3 == 0, |row| row % 32 == 31] {
                let cells = cells(rows, keep);
                check(&SparseColumn::from_cells(cells.iter().copied()), &cells);
            }
        }
    }

    #[test]
    fn a_column_grows_at_its_end() {
        let all = cells(200, |row| row % 5 < 2);
        for from in [0, 1, 31, 32, 33, 199] {
            let mut column = SparseColumn::from_cells(all[..from].iter().copied());
            all[from..].iter().for_each(|cell| column.push(*cell));
            check(&column, &all);
        }
    }

    #[test]
    fn only_present_values_take_room() {
        let column = SparseColumn::from_cells(cells(3200, |row| row % 100 == 0).into_iter());
        let words = 100 * std::mem::size_of::<Word>();
        assert_eq!(column.heap_bytes(), words + 32 * std::mem::size_of::<usize>());
    }
}
