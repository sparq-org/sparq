//! Block output from the last join of a SELECT. The caller owns the plan and inputs.

use super::answer_part::Part;
use super::*;
use crate::{AnswerPart, PartEnd};
use std::hash::{DefaultHasher, Hasher};
use std::ops::Range;

/// Rows of the first block. Small, as the first solutions wait for it.
const BLOCK_FIRST: usize = 1024;
/// Grow subsequent blocks to amortize filtering and encoding. Also the most probe rows to look
/// up before their solutions are joined.
const BLOCK_MAX: usize = 262_144;
/// Estimated solutions below which streaming cannot gain anything.
const MIN_ROWS: usize = 16_384;
#[cfg(feature = "parallel")]
const PAR_ROWS: usize = PAR_THRESHOLD;
#[cfg(not(feature = "parallel"))]
const PAR_ROWS: usize = usize::MAX;
#[cfg(feature = "parallel")]
const WRITE_WEIGHT: usize = 2;
/// Rows that are written before the text can leave, if one thread does the work.
const WRITE_ROWS: usize = 512;

/// Per-thread switches and counters for tests (`sparq_engine::stream_pipeline_testing`).
pub(crate) mod testing {
    use std::cell::Cell;

    #[derive(Clone, Copy)]
    pub(crate) struct Config {
        pub(crate) enabled: bool,
        pub(crate) block_first: usize,
        pub(crate) block_max: usize,
        pub(crate) min_rows: usize,
        #[cfg_attr(not(feature = "parallel"), allow(dead_code))]
        pub(crate) parallel_rows: usize,
    }

    #[derive(Clone, Copy, Default)]
    pub(crate) struct Stats {
        pub(crate) streamed: usize,
        pub(crate) blocks: usize,
        pub(crate) joined: usize,
        pub(crate) joins: [usize; 3],
        #[cfg_attr(not(feature = "parallel"), allow(dead_code))]
        pub(crate) parallel: usize,
    }

    thread_local! {
        pub(crate) static CONFIG: Cell<Config> = const { Cell::new(Config {
            enabled: true,
            block_first: super::BLOCK_FIRST,
            block_max: super::BLOCK_MAX,
            min_rows: super::MIN_ROWS,
            parallel_rows: super::PAR_ROWS,
        }) };
        pub(crate) static STATS: Cell<Stats> = const { Cell::new(Stats {
            streamed: 0,
            blocks: 0,
            joined: 0,
            joins: [0; 3],
            parallel: 0,
        }) };
    }

    pub(crate) fn count(f: impl FnOnce(&mut Stats)) {
        STATS.with(|s| {
            let mut stats = s.get();
            f(&mut stats);
            s.set(stats);
        });
    }
}

/// Why a stream ended before its last solution.
enum Stop {
    /// LIMIT is satisfied. The document is complete.
    Full,
    /// The consumer went away.
    Gone,
    /// This part has as many rows as it may have, and there are more.
    PartFull,
    /// The rows of earlier parts are no longer the same.
    Moved,
    Failed(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Failed(e)
    }
}

/// The shape and consumer are borrowed. Create the document only once a join accepts it.
pub(super) struct Sink<'s> {
    vars: &'s [Variable],
    emit: &'s mut dyn FnMut(String) -> ControlFlow<()>,
    flush: usize,
    skip: usize,
    remaining: usize,
    distinct: bool,
    order: Option<&'s [OrderExpression]>,
    prefix: Option<Bindings>,
    doc: Option<Box<Document>>,
    part: Option<&'s mut Part>,
}

pub(super) struct Document {
    text: String,
    pub(super) written: usize,
    seen: Option<Seen>,
    pool: Pool,
    stop: Option<Stop>,
}

impl Document {
    pub(super) fn new(head: String, distinct: bool) -> Self {
        Self {
            text: head,
            written: 0,
            seen: distinct.then(Seen::default),
            pool: Pool::default(),
            stop: None,
        }
    }

    pub(super) fn stopped(&self) -> bool {
        self.stop.is_some()
    }

    fn write<R: Sync>(
        &mut self,
        rows: &[R],
        flush: usize,
        emit: &mut dyn FnMut(String) -> ControlFlow<()>,
        encode: impl Fn(&R, &mut String, &mut [RecentTerm]) + Sync,
    ) {
        let comma = self.written > 0;
        let write = |r: Range<usize>| {
            let mut text = String::new();
            let mut recent = [None; RECENT_TERMS];
            for (i, row) in rows[r.clone()].iter().enumerate() {
                if comma || r.start + i != 0 {
                    text.push(',');
                }
                encode(row, &mut text, &mut recent);
            }
            (r.len(), text)
        };
        let mut push = |(count, part): (usize, String)| {
            if self.text.is_empty() {
                self.text = part;
            } else {
                self.text.push_str(&part);
            }
            self.written += count;
            if self.text.len() >= flush {
                budget::check_with_width(self.written, 1)?;
                if emit(std::mem::take(&mut self.text)).is_break() {
                    return Err(Stop::Gone);
                }
            }
            Ok(())
        };
        // A buffered UNION branch can be larger than a join block.
        self.stop = (0..rows.len())
            .step_by(BLOCK_MAX)
            .try_for_each(|i| {
                self.pool
                    .run(i..rows.len().min(i + BLOCK_MAX), write, &mut push)
            })
            .err();
    }

    /// [`write`](Self::write) for the rows that belong to `part`.
    pub(super) fn write_part<R: Sync>(
        &mut self,
        part: &mut Part,
        rows: &[R],
        flush: usize,
        emit: &mut dyn FnMut(String) -> ControlFlow<()>,
        hash: impl Fn(&R, &mut DefaultHasher),
        encode: impl Fn(&R, &mut String, &mut [RecentTerm]) + Sync,
    ) {
        if rows.is_empty() {
            return;
        }
        // From here on the query must keep its plan, whether or not a chunk leaves.
        budget::commit_output();
        let (before, rows) = rows.split_at(part.skip.min(rows.len()));
        if !part.pass(before, &hash) {
            self.stop = Some(Stop::Moved);
            return;
        }
        let written = self.written;
        let fits = &rows[..rows.len().min(part.max_rows - written)];
        self.write(fits, flush, emit, encode);
        part.delivered(&fits[..self.written - written], hash);
        if fits.len() < rows.len() && self.stop.is_none() {
            self.stop = Some(Stop::PartFull);
        }
    }

    /// Ends the document of a part. `error` is what stopped the evaluation after the last row.
    pub(super) fn close(
        mut self,
        part: &Part,
        error: Option<String>,
        close: &mut dyn FnMut(&AnswerPart) -> String,
        emit: &mut dyn FnMut(String) -> ControlFlow<()>,
    ) -> Result<AnswerPart, String> {
        let end = match self.stop.take() {
            Some(Stop::Gone) => {
                return Ok(AnswerPart {
                    rows: self.written,
                    end: PartEnd::Abandoned,
                })
            }
            Some(Stop::Moved) => {
                return Ok(AnswerPart {
                    rows: 0,
                    end: PartEnd::Moved,
                })
            }
            Some(Stop::PartFull) => part.full(self.written)?,
            Some(Stop::Failed(e)) => part.end(self.written, self.seen.is_some(), Some(e))?,
            Some(Stop::Full) | None => {
                let error = error.or_else(|| budget::check(self.written).err());
                part.end(self.written, self.seen.is_some(), error)?
            }
        };
        if end.end != PartEnd::Moved {
            self.text.push_str(&close(&end));
            let _ = emit(self.text);
        }
        Ok(end)
    }
}

impl<'s> Sink<'s> {
    pub(super) fn new(
        pattern: &'s GraphPattern,
        flush: usize,
        emit: &'s mut dyn FnMut(String) -> ControlFlow<()>,
        part: Option<&'s mut Part>,
    ) -> Option<Self> {
        use GraphPattern as P;
        let config = testing::CONFIG.get();
        if cfg!(target_arch = "wasm32")
            || !config.enabled
            || trace::enabled()
            || view::active()
            || budget::evaluation_capacity_active()
        {
            return None;
        }
        #[cfg(feature = "zk")]
        if crate::zk::enabled() {
            return None;
        }
        let (skip, remaining, body) = match pattern {
            P::Slice {
                inner,
                start,
                length,
            } => (*start, length.unwrap_or(usize::MAX), inner.as_ref()),
            other => (0, usize::MAX, other),
        };
        let (distinct, body) = match body {
            P::Distinct { inner } => (true, inner.as_ref()),
            P::Reduced { inner } => (false, inner.as_ref()),
            other => (false, other),
        };
        let P::Project { inner, variables } = body else {
            return None;
        };
        let (order, inner) = match inner.as_ref() {
            P::OrderBy { inner, expression } => (Some(expression.as_slice()), inner.as_ref()),
            inner => (None, inner),
        };
        // The input of an ordered join is complete before it starts, so an early end always pays.
        let least = if order.is_some() { 1 } else { config.min_rows };
        if remaining < least
            || !supported(inner, true)
            || variables
                .iter()
                .any(|v| v.as_str().starts_with(BNODE_VAR_PREFIX))
        {
            return None;
        }
        Some(Self {
            vars: variables,
            emit,
            flush,
            skip,
            remaining,
            distinct,
            order,
            prefix: None,
            doc: None,
            part,
        })
    }

    pub(super) fn large_limit(&self) -> bool {
        if budget::working_set_limited() {
            // The rows that the limits allow are still a part of the answer.
            return self.part.is_some()
                && !budget::fits(self.skip.saturating_add(self.remaining), 1);
        }
        self.remaining >= MIN_ROWS
    }

    pub(super) fn input(
        &mut self,
        graph: &Graph,
        local: &mut LocalVocab,
        inner: &GraphPattern,
        capped: bool,
    ) -> Result<Bindings, String> {
        if let GraphPattern::Union { left, right } = inner {
            if budget::working_set_limited() {
                // A later branch could still choose a plan that needs a retry.
                if matches!(right.as_ref(), GraphPattern::Union { .. }) {
                    return eval_graph_pattern(graph, local, inner);
                }
                self.prefix = Some(eval_graph_pattern(graph, local, left)?);
                self.branch(graph, local, right, false)?;
            } else {
                self.branch(graph, local, inner, capped)?;
            }
            let b = self
                .prefix
                .take()
                .unwrap_or_else(|| Bindings::unsorted(vec![], vec![]));
            budget::check_with_width(b.rows.len(), b.vars.len())?;
            return Ok(b);
        }
        if let GraphPattern::OrderBy { inner, expression } = inner {
            let mut b = self.sorted_input(graph, local, inner)?;
            order_bindings(graph, local, &mut b, expression, None)?;
            return Ok(b);
        }
        let projection =
            cfg!(all(feature = "dp-planner", not(feature = "yannakakis"))).then_some(self.vars);
        eval_operator(graph, inner, &[], || {
            eval_pattern_to(graph, local, inner, projection, Some(self))
        })
    }

    /// The input of an ORDER BY. It is empty if the join gave the rows in order.
    pub(super) fn sorted_input(
        &mut self,
        graph: &Graph,
        local: &mut LocalVocab,
        inner: &GraphPattern,
    ) -> Result<Bindings, String> {
        eval_operator(graph, inner, &[], || {
            eval_pattern_to(graph, local, inner, None, Some(self))
        })
    }

    fn branch(
        &mut self,
        graph: &Graph,
        local: &mut LocalVocab,
        p: &GraphPattern,
        capped: bool,
    ) -> Result<(), String> {
        if self.stopped() {
            return Ok(());
        }
        if let GraphPattern::Union { left, right } = p {
            self.branch(graph, local, left, capped)?;
            return self.branch(graph, local, right, capped);
        }
        let b = if capped {
            let pending = self.prefix.as_ref().map_or(0, |b| b.rows.len());
            let cap = (self.skip + self.remaining).saturating_sub(pending);
            if cap == 0 {
                return Ok(());
            }
            match try_capped(graph, local, p, cap, CapUse::Slice, Some(self))? {
                Some(b) => b,
                None => eval_graph_pattern(graph, local, p)?,
            }
        } else {
            eval_operator(graph, p, &[], || {
                eval_pattern_to(graph, local, p, None, Some(self))
            })?
        };
        if self.started() {
            self.buffered(graph, b);
        } else {
            self.prefix = Some(match self.prefix.take() {
                Some(left) => union_bindings(left, b),
                None => b,
            });
        }
        Ok(())
    }

    pub(super) fn started(&self) -> bool {
        self.doc.is_some()
    }

    fn stopped(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| d.stop.is_some())
    }

    pub(super) fn finish(self) -> Result<(), String> {
        let mut doc = self.doc.unwrap();
        match doc.stop {
            Some(Stop::Gone) => return Ok(()),
            Some(Stop::Failed(e)) => return Err(e),
            _ => {}
        }
        budget::check(doc.written)?;
        doc.text.push_str("]}}");
        let _ = (self.emit)(doc.text);
        Ok(())
    }

    /// [`finish`](Self::finish) for a part, also after a failed evaluation.
    pub(super) fn close(
        self,
        error: Option<String>,
        close: &mut dyn FnMut(&AnswerPart) -> String,
    ) -> Result<AnswerPart, String> {
        self.doc
            .unwrap()
            .close(self.part.unwrap(), error, close, self.emit)
    }

    /// Whether all rows so far went to earlier parts, and none of them is kept.
    fn passing(&self) -> bool {
        self.part.as_ref().is_some_and(|p| p.skip > 0)
            && self.doc.as_ref().is_some_and(|d| d.seen.is_none())
    }

    fn buffered(&mut self, graph: &Graph, mut b: Bindings) {
        if !b.rows.is_empty() && !self.stopped() {
            let layout = Layout::new(self.vars, &b.vars);
            self.write::<true>(graph, &layout, &mut b.rows);
        }
    }

    fn write<const SPARSE: bool>(&mut self, graph: &Graph, layout: &Layout, rows: &mut Vec<Row>) {
        let doc = self.doc.as_mut().unwrap();
        if let Some(seen) = &mut doc.seen {
            seen.retain(rows, &layout.project);
        }
        let skip = self.skip.min(rows.len());
        self.skip -= skip;
        let n = (rows.len() - skip).min(self.remaining);
        self.remaining -= n;
        let rows = &rows[skip..skip + n];
        let encode = |row: &Row, text: &mut String, recent: &mut [RecentTerm]| {
            write_store_row::<SPARSE>(graph, &layout.cols, row, text, recent)
        };
        match &mut self.part {
            None => doc.write(rows, self.flush, self.emit, encode),
            Some(part) => {
                let hash = |row: &Row, digest: &mut DefaultHasher| {
                    layout
                        .project
                        .iter()
                        .for_each(|c| digest.write_u32(c.map_or(NO_ID, |c| row[c])))
                };
                doc.write_part(part, rows, self.flush, self.emit, hash, encode);
            }
        }
        let whole = self.part.is_some() || !budget::working_set_limited();
        if self.remaining == 0 && doc.stop.is_none() && whole {
            doc.stop = Some(Stop::Full);
        }
    }
}

fn supported(p: &GraphPattern, union: bool) -> bool {
    use GraphPattern as P;
    match p {
        P::Union { left, right } if union => supported(left, true) && supported(right, true),
        P::Join { left, right } => supported(left, false) && supported(right, false),
        P::Filter { inner, expr } => supported(inner, false) && plain_test(expr),
        P::Bgp { patterns } => !patterns.iter().any(has_quoted_triple_term),
        _ => false,
    }
}

struct Layout {
    cols: Vec<(String, usize)>,
    project: Vec<Option<usize>>,
}

impl Layout {
    fn new(vars: &[Variable], input: &[Variable]) -> Self {
        let col = |v: &Variable| input.iter().position(|i| i == v);
        Self {
            cols: json_layout(vars, col).1,
            project: vars.iter().map(col).collect(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Join {
    Hash,
    Merge,
    Bind,
}

/// Only the root of the chosen binary tree receives this output.
pub(super) struct JoinSink<'a, 's> {
    sink: &'a mut Sink<'s>,
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    residual: &'a [Expression],
    #[cfg(feature = "id-filter-fastpath")]
    patterns: &'a [TriplePattern],
    /// Variables of the join that no literal can bind.
    #[cfg(feature = "id-filter-fastpath")]
    nodes: Option<Vec<Variable>>,
    streamed: bool,
}

impl<'a, 's> JoinSink<'a, 's> {
    pub(super) fn new(
        sink: &'a mut Sink<'s>,
        graph: &'a Graph,
        local: &'a LocalVocab<'a>,
        _patterns: &'a [TriplePattern],
        residual: &'a [Expression],
    ) -> Self {
        Self {
            sink,
            graph,
            local,
            residual,
            #[cfg(feature = "id-filter-fastpath")]
            patterns: _patterns,
            #[cfg(feature = "id-filter-fastpath")]
            nodes: None,
            streamed: false,
        }
    }

    pub(super) fn streamed(&self) -> bool {
        self.streamed
    }

    pub(super) fn stopped(&self) -> bool {
        self.sink.stopped()
    }

    // A large range on its own is common even for a point lookup.
    pub(super) fn admits(&self, left: usize, right: usize) -> bool {
        left.min(right) >= testing::CONFIG.get().min_rows / 16
            && self.admits_estimate(left.max(right))
            && (self.residual.is_empty() || !budget::working_set_limited())
    }

    pub(super) fn admits_estimate(&self, size: usize) -> bool {
        size >= testing::CONFIG.get().min_rows
            && !budget::replanned()
            // A part may end at the cap, other answers would be lost there.
            && (!budget::working_set_limited() || self.sink.part.is_some() || budget::fits(size, 1))
            && !budget::exhausted(0)
    }

    /// `None` if the answer needs another order than the join gives.
    pub(super) fn begin<'b>(
        &'b mut self,
        kind: Join,
        vars: &[Variable],
        probe: Probe<'b>,
    ) -> Option<Blocks<'b, 's>> {
        let config = testing::CONFIG.get();
        let first = config.block_first.max(1);
        let (order, next) = match self.sink.order {
            None => (None, first),
            Some(keys) => {
                let order = Order {
                    columns: sort_columns(probe.vars, keys)?,
                    probe,
                };
                // A few rows from everywhere rule out most tables.
                let step = order.probe.rows.len() / 64 + 1;
                if !order.holds(
                    self.graph,
                    self.local,
                    order.probe.rows.iter().step_by(step),
                ) {
                    return None;
                }
                // Reading all sort keys only pays if many solutions follow, or no more.
                let wanted = self.sink.skip.saturating_add(self.sink.remaining);
                let many = (order.probe.rows.len() / 8).max(first);
                (Some(order), wanted.min(many).min(held_rows(vars)))
            }
        };
        let union = self.sink.prefix.as_ref().map(|b| {
            let extra = vars.iter().filter(|v| !b.vars.contains(v)).count();
            (b.rows.len(), b.vars.len() + extra)
        });
        let mut blocks = Blocks {
            graph: self.graph,
            local: self.local,
            residual: self.residual,
            #[cfg(feature = "id-filter-fastpath")]
            patterns: self.patterns,
            #[cfg(feature = "id-filter-fastpath")]
            nodes: &mut self.nodes,
            layout: Layout::new(self.sink.vars, vars),
            batch: Bindings::unsorted(vars.to_vec(), vec![]),
            sink: self.sink,
            streamed: &mut self.streamed,
            kind,
            order,
            pool: Pool::default(),
            union,
            total: 0,
            next,
            max: config.block_max.max(1),
        };
        if blocks.order.is_none() {
            blocks.start();
        }
        Some(blocks)
    }
}

/// How many rows a join can hold for a sort, and one more so that the limit is noticed.
fn held_rows(vars: &[Variable]) -> usize {
    budget::admitted_rows(vars.len()).saturating_add(1)
}

/// The input that a join reads row by row. Its solutions have the same order.
pub(super) struct Probe<'a> {
    pub(super) vars: &'a [Variable],
    pub(super) rows: &'a [Row],
    /// Set if the rows of a run with the same value in this column can come more than once.
    pub(super) run: Option<usize>,
}

/// An ORDER BY that the probe rows may satisfy already.
struct Order<'a> {
    columns: Vec<(bool, usize)>,
    probe: Probe<'a>,
}

impl Order<'_> {
    fn holds<'r>(
        &self,
        graph: &Graph,
        local: &LocalVocab,
        mut rows: impl Iterator<Item = &'r Row>,
    ) -> bool {
        let Some(mut last) = rows.next() else {
            return true;
        };
        rows.all(|row| {
            let order = cmp_columns(graph, local, &self.columns, last, row);
            let same_run = self.probe.run.is_some_and(|c| last[c] == row[c]);
            last = row;
            order.is_eq() || (order.is_lt() && !same_run)
        })
    }
}

pub(super) struct Blocks<'a, 's> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    residual: &'a [Expression],
    #[cfg(feature = "id-filter-fastpath")]
    patterns: &'a [TriplePattern],
    #[cfg(feature = "id-filter-fastpath")]
    nodes: &'a mut Option<Vec<Variable>>,
    layout: Layout,
    batch: Bindings,
    sink: &'a mut Sink<'s>,
    streamed: &'a mut bool,
    kind: Join,
    /// To be checked before the first block leaves.
    order: Option<Order<'a>>,
    pool: Pool,
    union: Option<(usize, usize)>,
    total: usize,
    next: usize,
    max: usize,
}

impl Blocks<'_, '_> {
    fn start(&mut self) {
        *self.streamed = true;
        testing::count(|s| s.joins[self.kind as usize] += 1);
        if !self.sink.started() {
            testing::count(|s| s.streamed += 1);
            let head = json_layout(self.sink.vars, |_| None).0;
            self.sink.doc = Some(Box::new(Document::new(head, self.sink.distinct)));
        }
    }

    /// Takes the rows once there are enough of them. Returns whether to stop.
    #[inline]
    pub(super) fn full(&mut self, rows: &mut Vec<Row>) -> bool {
        rows.len() >= self.next && self.take(rows)
    }

    fn take(&mut self, rows: &mut Vec<Row>) -> bool {
        if let Some(order) = self.order.take() {
            let (graph, local, probe) = (self.graph, self.local, order.probe.rows);
            // Each part reads one row of the next.
            let part = |r: Range<usize>| order.holds(graph, local, probe[r.start..=r.end].iter());
            let all = |holds: bool| holds.then_some(()).ok_or(Stop::Full);
            let pairs = 0..probe.len().saturating_sub(1);
            if self.pool.run(pairs, part, all).is_ok() {
                self.start();
            }
        }
        if !*self.streamed {
            // All rows stay here to be sorted.
            testing::count(|s| s.joined = rows.len());
            let vars = &self.batch.vars;
            self.next = rows.len().saturating_add(self.max).min(held_rows(vars));
            return budget::check_with_width(rows.len(), vars.len()).is_err();
        }
        self.flush(rows)
    }

    pub(super) fn room(&self, used: usize) -> usize {
        self.next - used
    }

    /// Look up the probe rows in steps, on the workers if they are free, and join the hits in
    /// input order. `join` returns whether to stop.
    pub(super) fn probe<T: Copy + Send>(
        &mut self,
        rows: &[Row],
        find: impl Fn(&[Row], usize, &mut Vec<(usize, T)>) + Sync,
        mut join: impl FnMut(&mut Self, &Row, T) -> bool,
    ) {
        let (mut start, mut step) = (0, self.next.min(BLOCK_MAX));
        let mut parts = Vec::new();
        while start < rows.len() {
            let end = rows.len().min(start + step);
            let work = |r: Range<usize>| {
                let mut found = Vec::new();
                find(&rows[r.clone()], r.start, &mut found);
                found
            };
            let looked_up = self.pool.run(start..end, work, |part| {
                parts.push(part);
                Ok(())
            });
            // The limits keep the cause.
            if looked_up.is_err()
                || parts
                    .drain(..)
                    .flatten()
                    .any(|(i, hit)| join(self, &rows[i], hit))
            {
                return;
            }
            start = end;
            step = step.saturating_mul(8).min(BLOCK_MAX);
        }
    }

    /// The last rows. They stay in `rows` if the order was not checked or didn't fit.
    pub(super) fn flush(&mut self, rows: &mut Vec<Row>) -> bool {
        if !*self.streamed {
            return false;
        }
        if (!rows.is_empty() || self.sink.prefix.is_some()) && !self.sink.stopped() {
            testing::count(|s| {
                s.blocks += usize::from(!rows.is_empty());
                s.joined += rows.len();
            });
            self.total = self.total.saturating_add(rows.len());
            std::mem::swap(rows, &mut self.batch.rows);
            if let Err(e) = self.send() {
                self.sink.doc.as_mut().unwrap().stop = Some(Stop::Failed(e));
            }
            std::mem::swap(rows, &mut self.batch.rows);
            if self.sink.passing() {
                // Nothing of them is held, so the limits count from the first row of this part.
                self.total = 0;
                self.union.iter_mut().for_each(|(count, _)| *count = 0);
            }
            self.next = self.next.saturating_mul(8).min(self.max);
            if budget::working_set_limited()
                && !budget::fits(self.total.saturating_add(self.next), self.batch.vars.len())
            {
                self.next = self.next.min(BLOCK_FIRST);
            }
            // Keep the next filter on this thread if the workers are occupied.
            #[cfg(feature = "parallel")]
            if self.next >= PAR_THRESHOLD && !self.residual.is_empty() && !self.pool.has_room() {
                self.next = PAR_THRESHOLD - 1;
            }
        }
        rows.clear();
        self.sink.stopped()
    }

    /// The columns whose values compare by identity. Finding them can scan a whole predicate,
    /// so the first block doesn't wait for it.
    #[cfg(feature = "id-filter-fastpath")]
    fn node_cols(&mut self) -> FxHashSet<usize> {
        let vars = &self.batch.vars;
        if self.nodes.is_none() && self.total > self.batch.rows.len() {
            let cols = residual_filter_cols(self.graph, self.patterns, &self.batch, self.residual);
            *self.nodes = Some(cols.into_iter().map(|c| vars[c].clone()).collect());
        }
        let nodes = self.nodes.iter().flatten();
        nodes.filter_map(|v| self.batch.col(v)).collect()
    }

    fn send(&mut self) -> Result<(), String> {
        budget::check_with_width(self.total, self.batch.vars.len())?;
        #[cfg(feature = "id-filter-fastpath")]
        let nodes = self.node_cols();
        for f in self.residual {
            if self.batch.rows.is_empty() {
                break;
            }
            #[cfg(feature = "id-filter-fastpath")]
            with_idfast_nonlit_cols(nodes.clone(), || {
                apply_filter(self.graph, self.local, &mut self.batch, f)
            })?;
            #[cfg(not(feature = "id-filter-fastpath"))]
            apply_filter(self.graph, self.local, &mut self.batch, f)?;
        }
        if let Some((count, width)) = &mut self.union {
            *count = count.saturating_add(self.batch.rows.len());
            budget::check_with_width(*count, *width)?;
            if let Some(prefix) = self.sink.prefix.take() {
                self.sink.buffered(self.graph, prefix);
            }
        }
        if !self.sink.stopped() && !self.batch.rows.is_empty() {
            self.sink
                .write::<false>(self.graph, &self.layout, &mut self.batch.rows);
        }
        Ok(())
    }
}

// Only row-local expressions. A positive regex often leaves just a few rows.
fn plain_test(e: &Expression) -> bool {
    use spargebra::algebra::Function as F;
    use Expression as E;
    match e {
        E::NamedNode(_) | E::Literal(_) => true,
        E::Variable(_) | E::Bound(_) => true,
        E::Not(a) => match a.as_ref() {
            E::FunctionCall(F::Regex, args) if cfg!(feature = "regex") => args.iter().all(plain_test),
            a => plain_test(a),
        },
        E::UnaryPlus(a) | E::UnaryMinus(a) => plain_test(a),
        E::And(a, b)
        | E::Or(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => plain_test(a) && plain_test(b),
        E::In(e, list) => plain_test(e) && list.iter().all(plain_test),
        E::If(c, t, f) => plain_test(c) && plain_test(t) && plain_test(f),
        E::Coalesce(args) => args.iter().all(plain_test),
        E::FunctionCall(f, args) => {
            matches!(
                f,
                F::Str
                    | F::Lang
                    | F::LangMatches
                    | F::Datatype
                    | F::StrLen
                    | F::SubStr
                    | F::UCase
                    | F::LCase
                    | F::Contains
                    | F::StrStarts
                    | F::StrEnds
                    | F::Abs
                    | F::Ceil
                    | F::Floor
                    | F::Round
                    | F::Year
                    | F::Month
                    | F::Day
                    | F::IsIri
                    | F::IsBlank
                    | F::IsLiteral
                    | F::IsNumeric
            ) && args.iter().all(plain_test)
        }
        _ => false,
    }
}

/// The way to the worker pool. A stream keeps going while other queries occupy all workers,
/// so before each use a worker has to answer a ping.
#[derive(Default)]
struct Pool {
    /// A ping that was not answered in time and may still be in the queue.
    #[cfg(feature = "parallel")]
    ping: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl Pool {
    #[cfg(feature = "parallel")]
    fn has_room(&mut self) -> bool {
        use std::sync::atomic::{AtomicBool, Ordering};
        // A sleeping worker can take a few hundred microseconds to wake up. Giving up on it
        // costs far more, as one thread then does the whole step.
        const PATIENCE: std::time::Duration = std::time::Duration::from_micros(500);
        if rayon::current_thread_index().is_some() {
            return true; // The caller is a worker, so it does the work that nobody takes.
        }
        if rayon::current_num_threads() < 2 {
            return false;
        }
        let answered = |p: &std::sync::Arc<AtomicBool>| p.load(Ordering::Acquire);
        if self.ping.as_ref().is_some_and(|p| !answered(p)) {
            return false;
        }
        let ping = std::sync::Arc::new(AtomicBool::new(false));
        let reply = ping.clone();
        rayon::spawn(move || reply.store(true, Ordering::Release));
        let sent = std::time::Instant::now();
        while !answered(&ping) {
            if sent.elapsed() > PATIENCE {
                self.ping = Some(ping);
                return false;
            }
            std::thread::yield_now();
        }
        self.ping = None;
        true
    }

    /// Encode consecutive parts of a block and deliver them in input order.
    fn run<T: Send>(
        &mut self,
        range: Range<usize>,
        work: impl Fn(Range<usize>) -> T + Sync,
        mut take: impl FnMut(T) -> Result<(), Stop>,
    ) -> Result<(), Stop> {
        #[cfg(feature = "parallel")]
        if range.len().saturating_mul(WRITE_WEIGHT) >= testing::CONFIG.get().parallel_rows
            && range.len() > 1
            && self.has_room()
        {
            use rayon::prelude::*;
            testing::count(|s| s.parallel += 1);
            let limits = budget::snapshot();
            let size = range.len().div_ceil(rayon::current_num_threads() * 4);
            let parts: Vec<T> = (0..range.len().div_ceil(size))
                .into_par_iter()
                .map(|i| {
                    limits.worker_check(0)?;
                    let start = range.start + i * size;
                    Ok(work(start..range.end.min(start + size)))
                })
                .collect::<Result<_, _>>()
                .unwrap_or_else(budget::failed_worker_rows);
            budget::check(0)?;
            return parts.into_iter().try_for_each(take);
        }
        let mut start = range.start;
        while start < range.end {
            budget::check(0)?;
            let end = range.end.min(start.saturating_add(WRITE_ROWS));
            take(work(start..end))?;
            start = end;
        }
        Ok(())
    }
}

/// First-seen solutions. Most DISTINCT projections have two columns.
#[derive(Default)]
struct Seen {
    pairs: FxHashSet<(Id, Id)>,
    wide: FxHashSet<Row>,
}

impl Seen {
    fn retain(&mut self, rows: &mut Vec<Row>, project: &[Option<usize>]) {
        match project {
            [a] => rows.retain(|row| self.pairs.insert((a.map_or(NO_ID, |i| row[i]), NO_ID))),
            [Some(a), Some(b)] => rows.retain(|row| self.pairs.insert((row[*a], row[*b]))),
            [a, b] => rows.retain(|row| {
                self.pairs
                    .insert((a.map_or(NO_ID, |i| row[i]), b.map_or(NO_ID, |i| row[i])))
            }),
            _ => rows.retain(|row| {
                self.wide.insert(
                    project
                        .iter()
                        .map(|c| c.map_or(NO_ID, |i| row[i]))
                        .collect(),
                )
            }),
        }
    }
}

#[cfg(all(test, feature = "parallel"))]
mod tests {
    use super::*;

    #[cfg(feature = "dp-planner")]
    #[test]
    fn a_retry_never_replays_a_streamed_prefix() {
        let ttl = (0..180)
            .map(|i| format!("<urn:s> <urn:p> {i} ; <urn:q> {i} ; a <urn:T> .\n"))
            .collect::<String>();
        let graph = Graph::load_str(&ttl, "turtle").unwrap();
        let query = "SELECT ?x ?y { ?s a <urn:T> ; <urn:p> ?x ; <urn:q> ?y }";
        let config = testing::CONFIG.get();
        testing::CONFIG.set(testing::Config {
            min_rows: 0,
            ..config
        });
        for limits in [
            crate::QueryBudget {
                max_rows: Some(5000),
                ..Default::default()
            },
            crate::QueryBudget {
                max_bytes: Some(60000),
                ..Default::default()
            },
        ] {
            let error = crate::query_json_with_budget(&graph, query, &limits).unwrap_err();
            budget::RESTARTS.set(0);
            let mut text = String::new();
            let result = crate::query_json_stream_with_budget(&graph, query, &limits, |part| {
                assert_eq!(budget::RESTARTS.get(), 1, "output before retry");
                text.push_str(&part);
                ControlFlow::Continue(())
            });
            assert_eq!(budget::RESTARTS.take(), 1);
            assert_eq!(result, Err(error));
            assert!(!text.ends_with("]}}"));
        }
        testing::CONFIG.set(config);
    }

    /// A cancellation that only one poll can see must end the stream, whichever poll that is.
    #[test]
    fn no_poll_of_a_streamed_join_loses_a_cancellation() {
        let mut small = String::new();
        for d in 0..800 {
            let t = d % 40;
            small.push_str(&format!("<urn:t{t}> <urn:in> <urn:f> .\n"));
            small.push_str(&format!("<urn:d{d}> <urn:topic> <urn:t{t}> .\n"));
        }
        // One key has several parts of matches, and most probe rows have none.
        let mut heavy = String::from("<urn:k> <urn:right> 0 .\n");
        for i in 0..2500 {
            heavy.push_str(&format!("<urn:x{i}> <urn:left> <urn:k> .\n"));
            heavy.push_str(&format!("<urn:o{i}> <urn:right> {i} .\n"));
            heavy.push_str(&format!("<urn:p{i}> <urn:right> {i} .\n"));
        }
        let hash = "SELECT ?x ?n { ?x <urn:left> ?k . ?k <urn:right> ?n FILTER(?n >= 0) }";
        let cases = [
            (small, "SELECT ?t ?d { ?t <urn:in> ?f . ?d <urn:topic> ?t }", 8, 32),
            (heavy, hash, 4096, 4096),
        ];
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| {
            for (nt, query, block_first, block_max) in cases {
                let raw = Graph::load_str(&nt, "turtle").unwrap();
                let compressed = Graph::load_str_compressed(&nt, "turtle").unwrap();
                for (graph, parallel_rows) in [(&raw, 1), (&compressed, 1), (&raw, usize::MAX)] {
                    testing::CONFIG.set(testing::Config {
                        enabled: true,
                        block_first,
                        block_max,
                        min_rows: 0,
                        parallel_rows,
                    });
                    testing::STATS.take();
                    let mut after = 0;
                    while budget::with_poll_pulse(after, |limits| {
                        let mut text = String::new();
                        let result =
                            crate::query_json_stream_with_budget(graph, query, limits, |chunk| {
                                text.push_str(&chunk);
                                ControlFlow::Continue(())
                            });
                        match result {
                            Ok(()) => assert!(text.ends_with("]}}")),
                            Err(e) => {
                                assert_eq!(e, "query budget exceeded (cancelled)", "poll {after}");
                                assert!(!text.ends_with("]}}"));
                            }
                        }
                        DONE.set(text.ends_with("]}}"));
                    }) {
                        assert!(!DONE.get(), "poll {after} lost the cancellation: {query}");
                        after += 1;
                    }
                    assert!(DONE.get());
                    let stats = testing::STATS.get();
                    assert!(after > 20 && stats.streamed > 10, "{after} polls");
                    assert_eq!(stats.parallel > 0, parallel_rows == 1);
                }
            }
        });
    }

    thread_local! {
        static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
}
