//! One part of a SELECT answer in SPARQL JSON: rows that earlier parts delivered are passed over,
//! and a limit ends the part instead of failing the query.
//!
//! The next part evaluates the query again, so it is right only if the rows come in the same order.
//! A digest of the rows that were passed over checks that before anything is written.

use super::stream_pipeline::{testing, Document};
use super::*;
use crate::{BudgetExceeded, QueryFailure};
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::sync::OnceLock;

/// A place in an answer, see [`crate::query_json_part_prepared_with_budget`].
///
/// It is good for the same query over the same data, in the process that made it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    /// Rows before it.
    pub rows: usize,
    /// Digest of those rows and their order.
    pub digest: u64,
}

/// One part of an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnswerPart {
    /// Rows in this part.
    pub rows: usize,
    pub end: PartEnd,
}

/// How a part of an answer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartEnd {
    /// With the last row of the answer.
    Complete,
    /// At a limit. The next part starts at `next`. It is `None` if evaluating the query again can
    /// give other rows, or would stop at the same row.
    Stopped {
        reason: BudgetExceeded,
        next: Option<Position>,
    },
    /// The rows before the requested position are not the same any more. Nothing was written.
    Moved,
    /// The consumer broke off.
    Abandoned,
}

pub(crate) struct Part {
    after: Position,
    /// Rows of earlier parts that are still to come.
    pub(super) skip: usize,
    /// Over all rows of the answer up to here.
    digest: DefaultHasher,
    pub(super) max_rows: usize,
    /// Another evaluation gives the same rows in the same order.
    repeats: bool,
}

impl Part {
    pub(crate) fn new(after: Position, max_rows: Option<usize>, pattern: &GraphPattern) -> Self {
        // Positions stay in this process, so they need no fixed key. A random one keeps them from
        // telling anything about the ids.
        static KEY: OnceLock<RandomState> = OnceLock::new();
        Self {
            after,
            skip: after.rows,
            digest: KEY.get_or_init(RandomState::new).build_hasher(),
            max_rows: max_rows.unwrap_or(usize::MAX),
            repeats: crate::algebra_walk::is_deterministic(pattern),
        }
    }

    /// Passes over rows of earlier parts. Returns whether they are still the same.
    pub(super) fn pass<R>(&mut self, rows: &[R], hash: impl Fn(&R, &mut DefaultHasher)) -> bool {
        self.skip -= rows.len();
        self.delivered(rows, hash);
        rows.is_empty() || self.skip != 0 || self.digest.finish() == self.after.digest
    }

    pub(super) fn delivered<R>(&mut self, rows: &[R], hash: impl Fn(&R, &mut DefaultHasher)) {
        rows.iter().for_each(|row| hash(row, &mut self.digest));
    }

    /// The end of the part after `rows` rows, or the error that keeps it from being an answer.
    pub(super) fn end(
        &self,
        rows: usize,
        held: bool,
        error: Option<String>,
    ) -> Result<AnswerPart, String> {
        let end = match error {
            None if self.skip > 0 => PartEnd::Moved,
            None => PartEnd::Complete,
            Some(e) => match budget::failure() {
                Some(QueryFailure::Budget(reason))
                    if rows > 0 && reason != BudgetExceeded::Cancelled =>
                {
                    // The next part would keep the same rows and stop at the same limit.
                    self.stopped(rows, reason, !held || reason == BudgetExceeded::Deadline)
                }
                _ => return Err(e),
            },
        };
        Ok(AnswerPart { rows, end })
    }

    /// There are more rows than the caller wants in one part.
    pub(super) fn full(&self, rows: usize) -> Result<AnswerPart, String> {
        if rows == 0 {
            return Err(format!("query budget exceeded ({})", BudgetExceeded::Rows));
        }
        Ok(AnswerPart {
            rows,
            end: self.stopped(rows, BudgetExceeded::Rows, true),
        })
    }

    fn stopped(&self, rows: usize, reason: BudgetExceeded, moves_on: bool) -> PartEnd {
        let next = Position {
            rows: self.after.rows + rows,
            digest: self.digest.finish(),
        };
        PartEnd::Stopped {
            reason,
            next: (self.repeats && moves_on).then_some(next),
        }
    }
}

/// [`eval_select_json_emit`] for one part. `close` gives the text after the last row.
pub(crate) fn eval_select_json_part(
    graph: &Graph,
    pattern: &GraphPattern,
    flush: usize,
    part: &mut Part,
    close: &mut dyn FnMut(&AnswerPart) -> String,
    emit: &mut dyn FnMut(String) -> ControlFlow<()>,
) -> Result<AnswerPart, String> {
    budget::check(0)?;
    let (body, slice) = match pattern {
        GraphPattern::Slice {
            inner,
            start,
            length,
        } => (&**inner, (*start, length.unwrap_or(usize::MAX))),
        body => (body, (0, usize::MAX)),
    };
    let scanned = with_scan_plan(graph, body, |mut plan| {
        let mut doc = Document::new(std::mem::take(&mut plan.head), false);
        if !plan.empty {
            scan(graph, &plan, slice, &mut doc, flush, part, emit);
        }
        doc.close(part, None, close, emit)
    });
    if let Some(end) = scanned {
        return end;
    }
    let mut local = LocalVocab::for_dataset(graph);
    let mut sink = Sink::new(pattern, flush, emit, Some(part));
    let bindings = select_bindings(graph, &mut local, pattern, sink.as_mut());
    if let Some(sink) = sink.filter(Sink::started) {
        return sink.close(bindings.err(), close);
    }
    let bindings = bindings?;
    budget::check(bindings.rows.len())?;

    let vars: Vec<Variable> = bindings
        .vars
        .iter()
        .filter(|v| !v.as_str().starts_with(BNODE_VAR_PREFIX))
        .cloned()
        .collect();
    let (head, cols) = json_layout(&vars, |v| bindings.col(v));
    let columns: Vec<_> = cols.iter().map(|(_, c)| Some(*c)).collect();
    local
        .strings
        .check_output(bindings.rows.iter().map(|row| &row[..]), &columns)?;
    let mut doc = Document::new(head, false);
    let hash = |row: &Row, digest: &mut DefaultHasher| {
        for (_, c) in &cols {
            let id = row[*c];
            // Computed terms get their ids in the order of evaluation.
            if id != NO_ID && is_local(id) {
                local.term(id).hash(digest);
            } else {
                digest.write_u32(id);
            }
        }
    };
    let write = |row: &Row, s: &mut String, recent: &mut [RecentTerm]| {
        write_row::<true>(&cols, row, s, recent, |s, id| {
            write_id_json(graph, &local, id, s)
        })
    };
    doc.write_part(part, &bindings.rows, flush, emit, hash, write);
    doc.close(part, None, close, emit)
}

/// The rows that [`single_pattern_scan_json_emit`] writes.
fn scan(
    graph: &Graph,
    plan: &ScanPlan,
    (mut offset, mut limit): (usize, usize),
    doc: &mut Document,
    flush: usize,
    part: &mut Part,
    emit: &mut dyn FnMut(String) -> ControlFlow<()>,
) {
    let config = testing::CONFIG.get();
    let mut next = config.block_first.max(1);
    let mut found = Vec::new();
    let _ = graph
        .store()
        .scan_batches(&plan.pattern, plan.sort_col(), |scan| {
            let (_, mut rows) = pruned_scan_rows(&scan, &plan.pattern, plan.filter);
            while !rows.is_empty() {
                if budget::exhausted(doc.written) {
                    return ControlFlow::Break(());
                }
                testing::count(|s| s.blocks += 1);
                let (block, rest) = rows.split_at(rows.len().min(next));
                rows = rest;
                next = next.saturating_mul(8).min(config.block_max.max(1));
                found.extend(
                    block
                        .iter()
                        .filter_map(|row| plan.matching(graph, &scan, row)),
                );
                let skipped = offset.min(found.len());
                offset -= skipped;
                let fits = &found[skipped..];
                let fits = &fits[..fits.len().min(limit)];
                limit -= fits.len();
                doc.write_part(
                    part,
                    fits,
                    flush,
                    emit,
                    |spo: &[Id; 3], digest| spo.iter().for_each(|&id| digest.write_u32(id)),
                    |spo, s, recent| write_bound_row(graph, &plan.cols, spo, s, recent),
                );
                found.clear();
                if doc.stopped() || limit == 0 {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        });
}
