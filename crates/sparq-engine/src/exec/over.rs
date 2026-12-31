//! Computes the windows of [`crate::query_over`]. `window_syntax` gives each its own group: a
//! `SERVICE` with a private name, so that nothing moves a filter or a limit below the window.

use super::window_sum::WindowSum;
use super::*;
use crate::window::{FrameBound, FrameUnit, WindowFrame};
use crate::window_syntax::{Over, OverFunction, OVER};
use std::ops::Range;

pub(super) fn is_window(name: &NamedNodePattern) -> bool {
    matches!(name, NamedNodePattern::NamedNode(name) if name.as_str() == OVER)
}

/// The rows in the order of the window, one partition after the other.
struct Ordered {
    rows: Vec<usize>,
    /// For each position the start of its partition, and that of the rows that tie with it.
    starts: Vec<(usize, usize)>,
}

impl Ordered {
    fn new(
        partition: &[usize],
        compare: impl Fn(usize, usize) -> Ordering,
    ) -> Result<Self, String> {
        let mut rows: Vec<usize> = (0..partition.len()).collect();
        budget::check(0)?;
        rows.sort_by(|&a, &b| partition[a].cmp(&partition[b]).then_with(|| compare(a, b)));
        budget::check(0)?;
        let mut starts: Vec<(usize, usize)> = Vec::with_capacity(rows.len());
        for (at, &row) in rows.iter().enumerate() {
            starts.push(match at.checked_sub(1) {
                Some(last) if partition[rows[last]] == partition[row] => {
                    let (start, tied) = starts[last];
                    (
                        start,
                        if compare(rows[last], row).is_eq() {
                            tied
                        } else {
                            at
                        },
                    )
                }
                _ => (at, at),
            });
        }
        Ok(Self { rows, starts })
    }

    /// The position after the last one with the same `key` as the one at `from`.
    fn end(&self, from: usize, key: impl Fn((usize, usize)) -> usize) -> usize {
        let same = |start: &(usize, usize)| key(*start) == key(self.starts[from]);
        from + self.starts[from..].partition_point(same)
    }
}

/// The positions in the frame of `at`. All are positions in a partition of `len` rows, and
/// `tied` are the rows that tie with this one.
fn frame_of(frame: &WindowFrame, at: usize, len: usize, tied: &Range<usize>) -> Range<usize> {
    let current = if frame.unit == FrameUnit::Range {
        tied.clone()
    } else {
        at..at + 1
    };
    let offset = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
    let start = match frame.start {
        FrameBound::UnboundedPreceding => 0,
        FrameBound::Preceding(n) => at.saturating_sub(offset(n)),
        FrameBound::CurrentRow => current.start,
        FrameBound::Following(n) => at.saturating_add(offset(n)).min(len),
        FrameBound::UnboundedFollowing => len,
    };
    let end = match frame.end {
        FrameBound::UnboundedPreceding => 0,
        FrameBound::Preceding(n) => (at + 1).saturating_sub(offset(n)),
        FrameBound::CurrentRow => current.end,
        FrameBound::Following(n) => (at + 1).saturating_add(offset(n)).min(len),
        FrameBound::UnboundedFollowing => len,
    };
    start..end.max(start)
}

/// Evaluates the group of a window. A `SELECT` with many windows is a chain of such groups and
/// `BIND`s, which goes into a list here: each would need stack.
pub(super) fn eval_over(
    graph: &Graph,
    local: &mut LocalVocab,
    group: &GraphPattern,
) -> Result<Bindings, String> {
    let mut steps = Vec::new();
    let mut below = group;
    loop {
        below = match below {
            GraphPattern::Extend {
                inner,
                variable,
                expression,
            } => {
                steps.push((variable, expression));
                inner
            }
            GraphPattern::Service { name, inner, .. } if is_window(name) => inner,
            _ => break,
        };
    }
    let mut b = eval_graph_pattern(graph, local, below)?;
    for (variable, expression) in steps.into_iter().rev() {
        b = match Over::of(expression) {
            Some((over, args)) => add_window(graph, local, b, variable, &over, args)?,
            None => extend_bindings(graph, local, b, variable, expression)?,
        };
        budget::check_with_width(b.rows.len(), b.vars.len())?;
    }
    Ok(b)
}

/// Not inlined, because its variables would make the recursion above need more stack.
#[inline(never)]
fn add_window(
    graph: &Graph,
    local: &mut LocalVocab,
    mut b: Bindings,
    variable: &Variable,
    over: &Over,
    args: &[Expression],
) -> Result<Bindings, String> {
    let width = b.vars.len();
    let mut columns = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
        let column = match arg {
            Expression::Variable(v) => b.col(v),
            _ => None,
        };
        columns.push(match column {
            Some(column) => column,
            None => {
                let name = Variable::new_unchecked(format!("{} {i}", variable.as_str()));
                b = extend_bindings(graph, local, b, &name, arg)?;
                b.vars.len() - 1
            }
        });
    }
    let (values, keys) = columns.split_at(over.values);
    let (partition, order) = keys.split_at(over.partition);
    let ordered = order_rows(graph, local, &b, partition, order, &over.descending)?;
    let found = window_values(graph, local, &b, over, values, &ordered)?;
    for (row, id) in b.rows.iter_mut().zip(found) {
        row.truncate(width);
        row.push(id);
    }
    b.vars.truncate(width);
    b.vars.push(variable.clone());
    b.sorted_by = None;
    Ok(b)
}

/// Sorts by the comparison of `ORDER BY`. Rows that tie keep their order.
fn order_rows(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    partition: &[usize],
    order: &[usize],
    descending: &[bool],
) -> Result<Ordered, String> {
    let mut partitions: FxHashMap<Row, usize> = FxHashMap::default();
    let numbers: Vec<usize> = b
        .rows
        .iter()
        .map(|row| {
            let next = partitions.len();
            *partitions
                .entry(partition.iter().map(|&column| row[column]).collect())
                .or_insert(next)
        })
        .collect();
    if budget::canonical_answers() {
        let mut keys = Vec::with_capacity(b.rows.len());
        for row in &b.rows {
            budget::check_row()?;
            keys.push(
                order
                    .iter()
                    .map(|&column| term_of(graph, local, row[column]))
                    .collect::<Vec<_>>(),
            );
        }
        let columns: Vec<(usize, bool)> = descending.iter().copied().enumerate().collect();
        return Ordered::new(&numbers, |x, y| {
            crate::canonical::key_order(&keys[x], &keys[y], &columns)
        });
    }
    let mut keys = Vec::with_capacity(b.rows.len());
    for row in &b.rows {
        budget::check_row()?;
        let cell = |&column: &usize| match term_of(graph, local, row[column]) {
            Some(term) if budget::strict_numeric() => sort_cell_val(Value::Term(term)),
            _ => id_sort_cell(graph, local, row[column]),
        };
        keys.push(order.iter().map(cell).collect::<Vec<_>>());
    }
    Ordered::new(&numbers, |x, y| {
        for ((x, y), &descending) in keys[x].iter().zip(&keys[y]).zip(descending) {
            let found = cmp_sort_cells(graph, local, x, y);
            if found.is_ne() {
                return if descending { found.reverse() } else { found };
            }
        }
        Ordering::Equal
    })
}

/// The answer of the window for each row of `b`.
fn window_values(
    graph: &Graph,
    local: &mut LocalVocab,
    b: &Bindings,
    over: &Over,
    values: &[usize],
    ordered: &Ordered,
) -> Result<Vec<Id>, String> {
    let mut found = vec![NO_ID; b.rows.len()];
    let count = |n: usize| Value::Num(Num::Int(n as i64));
    let mut start = 0;
    while start < ordered.rows.len() {
        let end = ordered.end(start, |(partition, _)| partition);
        let rows = &ordered.rows[start..end];
        let cell = |at: usize, value: usize| b.rows[rows[at]][values[value]];
        let members = if over.function.is_aggregate() {
            0..rows.len()
        } else {
            0..0
        };
        // COUNT(*) reads the rows themselves.
        let row_member = || Some(Term::Literal(Literal::from(true)));
        let member = |at| {
            if values.is_empty() {
                row_member()
            } else {
                term_of(graph, local, cell(at, 0))
            }
        };
        let mut folded = Folded::new(over.function, members.map(member).collect());
        let (mut tied, mut distinct) = (0..0, 0);
        for (at, &row) in rows.iter().enumerate() {
            budget::check_row()?;
            if at == tied.end {
                tied = at..ordered.end(start + at, |(_, tied)| tied) - start;
                distinct += 1;
            }
            let shifted = |to: Option<usize>| match to.filter(|&to| to < rows.len()) {
                Some(to) => cell(to, 0),
                None if over.values > 1 => cell(at, 1),
                None => NO_ID,
            };
            let offset = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
            found[row] = match over.function {
                OverFunction::RowNumber => value_to_id(graph, local, &count(at + 1)),
                OverFunction::Rank => value_to_id(graph, local, &count(tied.start + 1)),
                OverFunction::DenseRank => value_to_id(graph, local, &count(distinct)),
                OverFunction::Ntile(n) => {
                    // The first `longer` buckets have one row more than the others.
                    let n = offset(n);
                    let (size, longer) = (rows.len() / n, rows.len() % n);
                    let bucket = match at.checked_sub(longer * (size + 1)) {
                        Some(rest) => longer + rest / size,
                        None => at / (size + 1),
                    };
                    value_to_id(graph, local, &count(bucket + 1))
                }
                OverFunction::Lag(n) => shifted(at.checked_sub(offset(n))),
                OverFunction::Lead(n) => shifted(at.checked_add(offset(n))),
                _ => folded.id(graph, local, frame_of(&over.frame, at, rows.len(), &tied))?,
            };
        }
        start = end;
    }
    Ok(found)
}

/// The aggregate of one frame after the other. A frame that only grows reads its new rows.
struct Folded {
    function: OverFunction,
    /// The members in the order of the window. `None` is unbound, which no aggregate reads.
    members: Vec<Option<Term>>,
    sums: WindowSum,
    last: Option<(Range<usize>, Value, Id)>,
}

impl Folded {
    fn new(function: OverFunction, members: Vec<Option<Term>>) -> Self {
        let summed = matches!(function, OverFunction::Sum | OverFunction::Avg);
        let sums = WindowSum::new(
            if summed { &members } else { &[] },
            budget::canonical_answers(),
        );
        Self {
            function,
            members,
            sums,
            last: None,
        }
    }

    fn id(
        &mut self,
        graph: &Graph,
        local: &mut LocalVocab,
        frame: Range<usize>,
    ) -> Result<Id, String> {
        let (mut from, mut value) = (frame.start, Value::Unbound);
        if let Some((last, found, id)) = &self.last {
            if *last == frame {
                return Ok(*id);
            }
            if last.start == frame.start && last.end <= frame.end {
                (from, value) = (last.end, found.clone());
            }
        }
        budget::check_rows(frame.end - from)?;
        let new = self.members[from..frame.end].iter().flatten();
        let value = match self.function {
            OverFunction::Sum => self
                .sums
                .sum(frame.clone())
                .map_or(Value::Unbound, Value::Term),
            OverFunction::Avg => self
                .sums
                .mean(frame.clone())
                .map_or(Value::Unbound, Value::Term),
            OverFunction::Min | OverFunction::Max => {
                let keep = if self.function == OverFunction::Min {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
                let best = Some(value).filter(|value| !matches!(value, Value::Unbound));
                minmax_values(
                    best.into_iter()
                        .chain(new.cloned().map(Value::Term))
                        .collect(),
                    keep,
                )
            }
            _ => {
                let before = if let Value::Num(Num::Int(n)) = value {
                    n
                } else {
                    0
                };
                Value::Num(Num::Int(before + new.count() as i64))
            }
        };
        let id = value_to_id(graph, local, &value);
        self.last = Some((frame, value, id));
        Ok(id)
    }
}
