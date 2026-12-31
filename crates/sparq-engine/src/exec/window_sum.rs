//! SUM and AVG over the frames of a window, with the arithmetic of the plain aggregates.

use super::*;
use std::ops::Range;

/// The cells of one partition in the order of the window. An unbound cell is no member.
pub(crate) struct WindowSum {
    cells: Vec<Option<Value>>,
    /// The frame that was added up last, its sum, and the number of its members.
    last: (Range<usize>, Option<(Sum, i64)>),
}

impl WindowSum {
    pub(crate) fn new(cells: &[Option<Term>], canonical: bool) -> Self {
        let member = |term: &Term| {
            let value = Value::Term(term.clone());
            match as_numeric(&value) {
                Some(n) => Value::Num(n),
                // Durations are no numbers in SPARQL 1.1.
                None if canonical => Value::Error,
                None => value,
            }
        };
        Self { cells: cells.iter().map(|cell| cell.as_ref().map(member)).collect(), last: (0..0, None) }
    }

    /// `None` if the frame has a member that can't be added.
    fn fold(&mut self, frame: Range<usize>) -> Option<(Sum, i64)> {
        let (last, sum) = &self.last;
        // A running total adds only its new rows.
        let (from, mut sum) = if last.start == frame.start && !last.is_empty() && last.end <= frame.end {
            (last.end, *sum)
        } else {
            (frame.start, Some((Sum::EMPTY, 0)))
        };
        for value in self.cells[from..frame.end].iter().flatten() {
            sum = sum.and_then(|(sum, count)| Some((sum.plus(value, count == 0)?, count + 1)));
        }
        self.last = (frame, sum);
        sum
    }

    pub(crate) fn sum(&mut self, frame: Range<usize>) -> Option<Term> {
        value_as_term(&self.fold(frame)?.0.total())
    }

    /// No answer for a frame without members, as in SQL.
    pub(crate) fn mean(&mut self, frame: Range<usize>) -> Option<Term> {
        let (sum, count) = self.fold(frame)?;
        if count == 0 {
            return None;
        }
        value_as_term(&sum.mean(count))
    }
}
