//! Joins for queries that can't tell all of their solutions apart.
//!
//! `COUNT(*)`, `GROUP BY` and `DISTINCT` drop variables that the joins below them still bind.
//! The number of solutions can grow with the square of the data while few of them differ in what
//! is left. So a join here drops each column as soon as nothing reads it any more, keeps equal
//! rows once, and notes how many solutions they stand for. If the query reads only the key of a
//! pattern, the length of its index range is enough and no triple is visited.
//!
//! The patterns are joined in the order of the ordinary greedy plan. No table here has more rows
//! than the one that the same step of that plan would build.
use super::*;
use sparq_core::store::Scan;
use std::borrow::Cow;

#[cfg(test)]
#[path = "folded_joins_tests.rs"]
mod tests;

/// More columns than this in one table leave the query to the ordinary plan.
const MAX_COLUMNS: usize = 4;

/// Longer lists of patterns or aggregates leave the query to the ordinary plan.
const MAX_PARTS: usize = 64;

/// Solutions for each distinct one from which it is better to wait for the last of them.
const STREAM_GAIN: f64 = 4.0;

/// Rows between two looks at the size of a growing table.
const SIZE_POLL: usize = 1024;

/// What a lookup of one key costs, in triples of a scan. A compressed store decodes a block.
const SEEK_COST: usize = 64;

/// Rows sorted between two looks at the limits.
const SORT_POLL: usize = 1 << 16;

/// The cells of a row, the first one in the highest bits, so that rows compare like their cells.
trait Cells: Copy + Ord + std::hash::Hash + Send + Sync {
    const EMPTY: Self;
    const COLUMNS: usize;
    fn with(self, col: usize, id: Id) -> Self;
    fn get(self, col: usize) -> Id;
}

macro_rules! cells {
    ($int:ty) => {
        impl Cells for $int {
            const EMPTY: Self = 0;
            const COLUMNS: usize = size_of::<$int>() / size_of::<Id>();
            #[inline]
            fn with(self, col: usize, id: Id) -> Self {
                self | (id as $int) << (Id::BITS as usize * (Self::COLUMNS - 1 - col))
            }
            #[inline]
            fn get(self, col: usize) -> Id {
                (self >> (Id::BITS as usize * (Self::COLUMNS - 1 - col))) as Id
            }
        }
    };
}
cells!(u64);
cells!(u128);

/// A number of solutions. `COUNT` can't give a larger one either.
type Count = i64;

/// Distinct rows, each with the number of solutions it stands for.
type Counted<C> = Vec<(C, Count)>;

/// Two widths are enough, and every step is compiled for each pair of them.
enum Table {
    Narrow(Counted<u64>),
    Wide(Counted<u128>),
}

/// Where a column of a step's output comes from.
#[derive(Clone, Copy)]
enum From {
    Table(usize),
    Triple(usize),
}

struct Step<'a> {
    pattern: IdPattern,
    estimate: usize,
    scan: Option<(usize, ScanCmp<'a>)>,
    tests: Vec<Test>,
    /// Whether a test also reads the table.
    tests_rows: bool,
    /// The place in the triple of the table's first column. Without one, every row meets every
    /// triple, and then the output reads one side at most.
    key: Option<usize>,
    out: SmallVec<[From; MAX_COLUMNS]>,
    /// No two output rows are equal.
    distinct: bool,
}

/// The rows of a step's output so far.
struct Output<C> {
    rows: Rows<C>,
    distinct: bool,
    width: usize,
    /// The number of terms, if a table with one cell for each of them can be used.
    terms: usize,
    /// The size at which the limits are read again.
    poll: usize,
}

enum Rows<C> {
    /// Ascending, unless no two rows are equal anyway.
    List(Counted<C>),
    Map(FxHashMap<C, Count>),
    /// One counter for each term of the dictionary. The map has all other IDs.
    Dense(Vec<Count>, FxHashMap<C, Count>),
}

enum Stop {
    /// The query has more solutions than fit in a counter.
    TooMany,
    Error(String),
}

impl std::convert::From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Error(e)
    }
}

impl<C: Cells> Output<C> {
    fn len(&self) -> usize {
        match &self.rows {
            Rows::List(rows) => rows.len(),
            Rows::Map(rows) => rows.len(),
            Rows::Dense(terms, rest) => terms.len() + rest.len(),
        }
    }

    #[inline]
    fn push(&mut self, row: C, count: Count) -> Result<(), Stop> {
        let slot = match &mut self.rows {
            Rows::List(rows) => match rows.last_mut() {
                Some((last, n)) if !self.distinct && *last >= row => {
                    if *last > row {
                        return self.unordered(row, count);
                    }
                    n
                }
                _ => {
                    rows.push((row, count));
                    return Ok(());
                }
            },
            Rows::Map(rows) => {
                if self.width == 1 && self.terms != 0 && rows.len() > self.terms / 16 {
                    return self.dense(row, count);
                }
                rows.entry(row).or_insert(0)
            }
            Rows::Dense(terms, rest) => match terms.get_mut(row.get(0) as usize) {
                Some(n) => n,
                None => rest.entry(row).or_insert(0),
            },
        };
        *slot = slot.checked_add(count).ok_or(Stop::TooMany)?;
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn unordered(&mut self, row: C, count: Count) -> Result<(), Stop> {
        if let Rows::List(rows) = &mut self.rows {
            self.rows = Rows::Map(std::mem::take(rows).into_iter().collect());
        }
        self.push(row, count)
    }

    #[cold]
    #[inline(never)]
    fn dense(&mut self, row: C, count: Count) -> Result<(), Stop> {
        let mut rows = std::mem::replace(
            &mut self.rows,
            Rows::Dense(vec![0; self.terms], FxHashMap::default()),
        );
        if let Rows::Map(rows) = &mut rows {
            for (row, count) in rows.drain() {
                self.push(row, count)?;
            }
        }
        self.push(row, count)
    }

    fn poll(&mut self) -> Result<(), String> {
        let size = self.len();
        if size >= self.poll {
            #[cfg(test)]
            tests::LAST_SIZE.set(size);
            self.poll = size + SIZE_POLL;
            budget::check(size)?;
        }
        Ok(())
    }

    /// The rows of a later piece.
    #[cfg(feature = "parallel")]
    fn append(&mut self, other: Self) -> Result<(), Stop> {
        for block in other.finish(false)?.chunks(SIZE_POLL) {
            budget::check_rows(block.len())?;
            for &(row, count) in block {
                self.push(row, count)?;
            }
            self.poll()?;
        }
        Ok(())
    }

    /// The rows, ascending if another step reads them.
    fn finish(self, sorted: bool) -> Result<Counted<C>, String> {
        let mut rows = match self.rows {
            Rows::List(rows) => rows,
            Rows::Map(rows) => rows.into_iter().collect(),
            Rows::Dense(terms, rest) => {
                let seen = terms.into_iter().enumerate().filter(|(_, n)| *n != 0);
                let mut rows: Counted<C> = seen
                    .map(|(id, n)| (C::EMPTY.with(0, id as Id), n))
                    .collect();
                rows.extend(rest);
                rows
            }
        };
        budget::check(rows.len())?;
        if sorted {
            sort(&mut rows, |row| row.0)?;
        }
        Ok(rows)
    }
}

/// Most of the work is in the blocks. The stable sort then merges them.
fn sort<T, K: Ord>(rows: &mut [T], key: impl Fn(&T) -> K) -> Result<(), String> {
    if !rows.is_sorted_by_key(&key) {
        for block in rows.chunks_mut(SORT_POLL) {
            budget::check_rows(8 * block.len())?;
            block.sort_unstable_by_key(&key);
        }
        if rows.len() > SORT_POLL {
            rows.sort_by_key(&key);
        }
    }
    Ok(())
}

type Vars = SmallVec<[Variable; MAX_COLUMNS]>;

/// The steps for a conjunction and the columns of the last table, or `None` for a shape that
/// the ordinary plan keeps.
fn plan<'a>(
    graph: &Graph,
    local: &LocalVocab,
    patterns: &[TriplePattern],
    scans: &[Option<(usize, ScanCmp<'a>)>],
    filters: &[Expression],
    keep: &[Variable],
    streamed: bool,
) -> Result<Option<(Vec<Step<'a>>, Vars)>, String> {
    let prepared = prepare_bgp(graph, patterns)?;
    // Without a match for a constant the ordinary plan reads nothing either.
    if prepared
        .iter()
        .any(|p| p.unsatisfiable || !distinct_pattern_vars(&p.pos_vars))
    {
        return Ok(None);
    }
    let (order, solutions, terms) = greedy_order(graph, &prepared);
    // Many solutions can leave one block after another. That is worth more than a small gain.
    let distinct: f64 = keep.iter().map(|v| terms[v]).product();
    if streamed
        && solutions >= stream_pipeline::testing::CONFIG.get().min_rows as f64
        && solutions < STREAM_GAIN * distinct
    {
        return Ok(None);
    }
    let mut filters: Vec<(&Expression, Vec<Variable>)> = filters
        .iter()
        .map(|filter| {
            let mut vars = FxHashSet::default();
            expr_vars(filter, &mut vars);
            (filter, vars.into_iter().collect())
        })
        .collect();
    let mut table = Vars::new();
    let mut steps = Vec::with_capacity(order.len());
    for (at, &i) in order.iter().enumerate() {
        let p = &prepared[i];
        let rest = &order[at + 1..];
        let mut shared = table.iter().filter(|v| p.var_pos(v).is_some());
        let key = shared.next().map(|v| p.var_pos(v).expect("shared"));
        if shared.next().is_some() {
            return Ok(None);
        }
        let from = |v: &Variable| match table.iter().position(|c| c == v) {
            Some(col) => Some(From::Table(col)),
            None => p.var_pos(v).map(From::Triple),
        };
        let mut tests = Vec::new();
        filters.retain(|(filter, vars)| match vars.iter().map(from).collect() {
            Some(from) => {
                tests.push(Test::new(local, filter, vars.clone(), from));
                false
            }
            None => true,
        });
        let read = |v: &Variable| {
            keep.contains(v)
                || rest.iter().any(|&j| prepared[j].var_pos(v).is_some())
                || filters.iter().any(|(_, vars)| vars.contains(v))
        };
        let mut out: Vec<(Variable, From)> = Vec::new();
        for (col, v) in table.iter().enumerate() {
            if read(v) {
                out.push((v.clone(), From::Table(col)));
            }
        }
        let kept = out.len();
        let mut new = 0;
        for (pos, v) in p.pos_vars.iter().enumerate() {
            if let Some(v) = v.as_ref().filter(|v| !table.contains(v)) {
                new += 1;
                if read(v) {
                    out.push((v.clone(), From::Triple(pos)));
                }
            }
        }
        let used = out.len() - kept;
        // A product of two tables is left to the ordinary plan, unless one of them only counts.
        if out.len() > MAX_COLUMNS
            || key.is_none() && !table.is_empty() && (used != 0 || !tests.is_empty())
        {
            return Ok(None);
        }
        let distinct = kept == table.len() && (used == 0 || used == new);
        // The next step joins on the first column.
        if let Some(&next) = rest.first() {
            let mut joined =
                (0..out.len()).filter(|&c| prepared[next].var_pos(&out[c].0).is_some());
            if let Some(first) = joined.next() {
                out[..=first].rotate_right(1);
            }
        }
        if key.is_some_and(|pos| p.pos_vars[pos] != table.first().cloned()) {
            return Ok(None);
        }
        steps.push(Step {
            pattern: p.id_pat,
            estimate: p.est,
            scan: scans.get(i).copied().flatten(),
            tests_rows: tests
                .iter()
                .flat_map(|t| &t.from)
                .any(|from| matches!(from, From::Table(_))),
            tests,
            key,
            out: out.iter().map(|(_, from)| *from).collect(),
            distinct,
        });
        table = out.into_iter().map(|(v, _)| v).collect();
    }
    Ok(Some((steps, table)))
}

/// The order of the ordinary greedy plan, with its estimates of the number of solutions and of
/// the terms of each variable.
fn greedy_order(
    graph: &Graph,
    prepared: &[Prepared],
) -> (Vec<usize>, f64, FxHashMap<Variable, f64>) {
    let mut stars = CsCtx::new(prepared);
    let mut done = vec![false; prepared.len()];
    let mut distinct = FxHashMap::default();
    let mut rows = 0.0;
    let order = (0..prepared.len())
        .map(|at| {
            let next = if at == 0 {
                let seed = goo_seed(prepared);
                rows = prepared[seed].est as f64;
                seed
            } else {
                let (next, joined, _) = goo_pick(graph, prepared, &done, &distinct, rows, &stars);
                rows = joined;
                next
            };
            done[next] = true;
            stars.note_done(next);
            record_pattern_ndv(graph, prepared, next, rows, &mut distinct, &stars);
            next
        })
        .collect();
    (order, rows, distinct)
}

/// A filter over the row of a step that first has all of its variables.
struct Test {
    expr: CompiledExpr,
    cost: usize,
    /// The table that the expression was compiled for has these columns and no rows.
    row: Bindings,
    from: SmallVec<[From; MAX_COLUMNS]>,
}

impl Test {
    fn new(
        local: &LocalVocab,
        filter: &Expression,
        vars: Vec<Variable>,
        from: SmallVec<[From; MAX_COLUMNS]>,
    ) -> Self {
        let row = Bindings::unsorted(vars, Vec::new());
        Test {
            expr: compile_expr(filter, &row, local),
            cost: budget::rows_for_expressions([filter]),
            row,
            from,
        }
    }

    fn passes(
        &self,
        graph: &Graph,
        local: &LocalVocab,
        cell: impl Fn(From) -> Id,
    ) -> Result<bool, String> {
        budget::check_rows(self.cost)?;
        let row: Row = self.from.iter().map(|&from| cell(from)).collect();
        let value = eval_compiled(graph, local, &self.row, &row, &self.expr)?;
        Ok(effective_boolean(&value, local.ebv_semantics))
    }
}

/// The triples of a step, or how to find them.
enum Triples<'s> {
    /// They all meet every row of the table.
    All(Scan<'s>),
    /// Ascending in the column of the key.
    Sorted(Cow<'s, [[Id; 3]]>, [usize; 3], usize),
    /// Looked up for each key at this place of the pattern.
    Seek(usize),
}

impl<'s> Triples<'s> {
    fn new(graph: &'s Graph, table: usize, step: &Step) -> Result<Self, String> {
        let store = graph.store();
        let Some(pos) = step.key else {
            // The order of the first output column spares the next step a sort.
            return Ok(Triples::All(match step.out.first() {
                Some(From::Triple(pos)) => store.scan_sorted(&step.pattern, *pos),
                _ => store.scan(&step.pattern),
            }));
        };
        // A range that must be decoded, merged or sorted is read whole only for many keys.
        let seek = if store.is_compressed() {
            sparq_core::compress::BLOCK
        } else {
            SEEK_COST
        };
        let few = table.saturating_mul(seek) < step.estimate;
        if few && (store.is_compressed() || store.has_pending(&step.pattern)) {
            return Ok(Triples::Seek(pos));
        }
        let Scan { mut rows, perm } = store.scan_sorted(&step.pattern, pos);
        let order = perm.order();
        let col = order.iter().position(|&p| p == pos).expect("one of three");
        if col != step.pattern.iter().flatten().count() {
            // This store lacks the index that has the key next.
            if few {
                return Ok(Triples::Seek(pos));
            }
            budget::check_with_width(rows.len(), 3)?;
            sort(rows.to_mut(), |t| t[col])?;
        }
        Ok(Triples::Sorted(rows, order, col))
    }
}

/// The rows of `table` with one key, and all triples with that key.
struct Join<'j, I> {
    rows: &'j [(I, Count)],
    triples: &'j [[Id; 3]],
    order: [usize; 3],
}

/// What each thread needs to run a step.
struct Runner<'r, 'a> {
    graph: &'r Graph,
    local: &'r LocalVocab<'r>,
    step: &'r Step<'a>,
    terms: usize,
}

impl Runner<'_, '_> {
    fn output<O: Cells>(&self) -> Output<O> {
        Output {
            rows: Rows::List(Vec::new()),
            distinct: self.step.distinct,
            width: self.step.out.len(),
            terms: self.terms,
            poll: SIZE_POLL,
        }
    }

    fn join<I: Cells, O: Cells>(&self, j: Join<I>, output: &mut Output<O>) -> Result<(), Stop> {
        let col = |pos: usize| {
            j.order
                .iter()
                .position(|&p| p == pos)
                .expect("one of three")
        };
        let step = self.step;
        let mut left: SmallVec<[(usize, usize); MAX_COLUMNS]> = SmallVec::new();
        let mut right: SmallVec<[(usize, usize); 3]> = SmallVec::new();
        for (to, from) in step.out.iter().enumerate() {
            match *from {
                From::Table(c) => left.push((to, c)),
                From::Triple(pos) => right.push((to, col(pos))),
            }
        }
        let start = |row: I| {
            left.iter()
                .fold(O::EMPTY, |out, &(to, c)| out.with(to, row.get(c)))
        };
        let scan = step.scan.map(|(pos, cmp)| (col(pos), cmp));
        let passes = |t: &[Id; 3], tests: &[Test], row: I| -> Result<bool, String> {
            if scan
                .as_ref()
                .is_some_and(|(c, cmp)| !cmp.test_id(self.graph, t[*c]))
            {
                return Ok(false);
            }
            for test in tests {
                let cell = |from| match from {
                    From::Table(c) => row.get(c),
                    From::Triple(pos) => t[col(pos)],
                };
                if !test.passes(self.graph, self.local, cell)? {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        let plain = step.tests.is_empty() && scan.is_none();
        if right.is_empty() && !step.tests_rows {
            // The triples only count, and as often for each row.
            let mut matches = j.triples.len();
            if !plain {
                matches = 0;
                for block in j.triples.chunks(SIZE_POLL) {
                    budget::check_rows(block.len())?;
                    for t in block {
                        matches += usize::from(passes(t, &step.tests, I::EMPTY)?);
                    }
                }
            }
            budget::check_row()?;
            let rows = if matches == 0 { &[] } else { j.rows };
            for block in rows.chunks(SIZE_POLL) {
                budget::check_rows(block.len())?;
                for &(row, n) in block {
                    let n = n.checked_mul(matches as Count).ok_or(Stop::TooMany)?;
                    output.push(start(row), n)?;
                }
                output.poll()?;
            }
        } else {
            for &(row, n) in j.rows {
                let start = start(row);
                let mut matches: Count = 0;
                for block in j.triples.chunks(SIZE_POLL) {
                    budget::check_rows(block.len())?;
                    for t in block {
                        if !plain && !passes(t, &step.tests, row)? {
                            continue;
                        }
                        if right.is_empty() {
                            matches += 1;
                            continue;
                        }
                        output.push(
                            right.iter().fold(start, |out, &(to, c)| out.with(to, t[c])),
                            n,
                        )?;
                    }
                    output.poll()?;
                }
                if matches != 0 {
                    output.push(start, n.checked_mul(matches).ok_or(Stop::TooMany)?)?;
                }
            }
        }
        Ok(())
    }

    /// The join of some neighbouring rows of the table.
    fn part<I: Cells, O: Cells>(
        &self,
        table: &[(I, Count)],
        triples: &Triples,
    ) -> Result<Output<O>, Stop> {
        let mut output = self.output();
        let runs = table.chunk_by(|a, b| a.0.get(0) == b.0.get(0));
        match triples {
            Triples::All(scan) => {
                let triples = &*scan.rows;
                let order = scan.perm.order();
                self.join(
                    Join {
                        rows: table,
                        triples,
                        order,
                    },
                    &mut output,
                )?;
            }
            &Triples::Seek(pos) => {
                let mut bound = self.step.pattern;
                for rows in runs {
                    budget::check_row()?;
                    bound[pos] = Some(rows[0].0.get(0));
                    let scan = self.graph.store().scan(&bound);
                    let order = scan.perm.order();
                    self.join(
                        Join {
                            rows,
                            triples: &scan.rows,
                            order,
                        },
                        &mut output,
                    )?;
                }
            }
            Triples::Sorted(triples, order, col) => {
                let (order, col) = (*order, *col);
                let mut rest: &[[Id; 3]] = triples;
                for rows in runs {
                    let key = rows[0].0.get(0);
                    rest = &rest[bind_seek(rest, col, key)..];
                    let Some(first) = rest.first() else { break };
                    if first[col] != key {
                        budget::check_row()?;
                        continue;
                    }
                    let (triples, after) = rest.split_at(equal_run_len(rest, |t| t[col] == key));
                    rest = after;
                    self.join(
                        Join {
                            rows,
                            triples,
                            order,
                        },
                        &mut output,
                    )?;
                }
            }
        }
        Ok(output)
    }

    fn run<I: Cells, O: Cells>(
        &self,
        table: &[(I, Count)],
        last: bool,
    ) -> Result<Counted<O>, Stop> {
        let _width = budget::row_width(self.step.out.len() + 2);
        let triples = Triples::new(self.graph, table.len(), self.step)?;
        #[cfg(feature = "parallel")]
        {
            let least = PAR_THRESHOLD;
            #[cfg(test)]
            let least = tests::PIECES_FROM.get().unwrap_or(least);
            if table.len().max(self.step.estimate) >= least && rayon::current_num_threads() > 1 {
                return Ok(self.parallel(table, triples)?.finish(!last)?);
            }
        }
        Ok(self.part(table, &triples)?.finish(!last)?)
    }

    /// The same join in pieces, which are put together in their order.
    #[cfg(feature = "parallel")]
    fn parallel<I: Cells, O: Cells>(
        &self,
        table: &[(I, Count)],
        triples: Triples,
    ) -> Result<Output<O>, Stop> {
        use rayon::prelude::*;
        let pieces = 4 * rayon::current_num_threads();
        let state = WorkerState::capture();
        let done = |part: Result<Output<O>, Stop>| match part {
            Ok(output) => Ok(Some(output)),
            Err(Stop::TooMany) => Ok(None),
            Err(Stop::Error(e)) => Err(e),
        };
        let parts: Result<Vec<Option<Output<O>>>, String> = if let Triples::All(scan) = &triples {
            let order = scan.perm.order();
            scan.rows
                .par_chunks(scan.rows.len().div_ceil(pieces).max(1))
                .map_init(
                    || state.enter(),
                    |_, triples| {
                        let mut output = self.output();
                        done(
                            self.join(
                                Join {
                                    rows: table,
                                    triples,
                                    order,
                                },
                                &mut output,
                            )
                            .map(|()| output),
                        )
                    },
                )
                .collect()
        } else {
            table
                .par_chunks(table.len().div_ceil(pieces).max(1))
                .map_init(|| state.enter(), |_, rows| done(self.part(rows, &triples)))
                .collect()
        };
        #[cfg(test)]
        tests::IN_PIECES.set(tests::IN_PIECES.get() + 1);
        let mut all = self.output();
        // Pieces of the triples find the same rows if the triples only count.
        all.distinct &= self.step.key.is_some()
            || self
                .step
                .out
                .iter()
                .any(|from| matches!(from, From::Triple(_)));
        for part in state.finish(parts)? {
            all.append(part.ok_or(Stop::TooMany)?)?;
        }
        Ok(all)
    }
}

impl Table {
    fn step(self, runner: &Runner, last: bool) -> Result<Table, Stop> {
        let narrow = runner.step.out.len() <= u64::COLUMNS;
        match (&self, narrow) {
            (Table::Narrow(rows), true) => runner.run(rows, last).map(Table::Narrow),
            (Table::Wide(rows), true) => runner.run(rows, last).map(Table::Narrow),
            (Table::Narrow(rows), false) => runner.run(rows, last).map(Table::Wide),
            (Table::Wide(rows), false) => runner.run(rows, last).map(Table::Wide),
        }
    }
}

/// Whether a filter reads variables and nothing that changes from one call to the next.
fn same_for_equal_rows(filter: &Expression) -> bool {
    struct Visit {
        reads: bool,
    }
    impl crate::algebra_walk::Visitor for Visit {
        fn expression(&mut self, e: &Expression) -> bool {
            use spargebra::algebra::Function as F;
            self.reads |= matches!(e, Expression::Variable(_) | Expression::Bound(_));
            match e {
                Expression::Exists(_) => false,
                Expression::FunctionCall(f, _) => {
                    !matches!(f, F::Rand | F::Uuid | F::StrUuid | F::BNode | F::Custom(_))
                }
                _ => true,
            }
        }
    }
    let mut visit = Visit { reads: false };
    crate::algebra_walk::all_expr(filter, &mut visit) && visit.reads
}

/// The distinct solutions of a conjunction over the variables in `keep`, with their numbers.
/// The conjunction must also bind the variables in `bound`. `streamed` says that the ordinary
/// plan can hand out solutions before it has found all of them.
fn solutions(
    graph: &Graph,
    local: &LocalVocab,
    inner: &GraphPattern,
    keep: &[Variable],
    bound: &[&Variable],
    streamed: bool,
) -> Result<Option<(Table, Vars)>, String> {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(None);
    }
    #[cfg(test)]
    if tests::OFF.get() {
        return Ok(None);
    }
    if keep.len() > MAX_COLUMNS
        || !is_conjunctive(inner)
        || local.substitute_exists_domains
        || !local.correlation.is_empty()
        || trace::enabled()
        || view::default_is_empty()
        || budget::evaluation_capacity_active()
        || budget::canonical_answers()
    {
        return Ok(None);
    }
    let (mut patterns, mut filters) = (Vec::new(), Vec::new());
    flatten_conjunction(inner, &mut patterns, &mut filters);
    let vars = collect_vars(&patterns);
    if !(2..=MAX_PARTS).contains(&patterns.len())
        || !keep
            .iter()
            .chain(bound.iter().copied())
            .all(|v| vars.contains(v))
        || vars.iter().all(|v| keep.contains(v))
        || patterns.iter().any(has_quoted_triple_term)
        || !bgp_uses_binary(&patterns)
    {
        return Ok(None);
    }
    let (scans, residual) = split_sargable(graph, &patterns, &filters);
    if !residual.iter().all(same_for_equal_rows) {
        return Ok(None);
    }
    // One term to compare with can lead to a few triples at once.
    #[cfg(feature = "value-join")]
    if eqjoin::literal_seed_plan(graph, &patterns, &scans, &residual)?.is_some() {
        return Ok(None);
    }
    let Some((steps, vars)) = plan(graph, local, &patterns, &scans, &residual, keep, streamed)?
    else {
        return Ok(None);
    };
    if budget::keep_ordinary_plan() {
        return Ok(None);
    }
    #[cfg(test)]
    tests::USED.set(tests::USED.get() + 1);
    let terms = if budget::working_set_limited() {
        0
    } else {
        graph.dict().len() + 1
    };
    let mut table = Table::Narrow(vec![(u64::EMPTY, 1)]);
    for (i, step) in steps.iter().enumerate() {
        let runner = Runner {
            graph,
            local,
            step,
            terms,
        };
        table = match table.step(&runner, i + 1 == steps.len()) {
            Ok(next) => next,
            Err(Stop::TooMany) => return Ok(None),
            Err(Stop::Error(e)) => return Err(e),
        };
    }
    Ok(Some((table, vars)))
}

impl Table {
    /// Calls `visit` with the cells for `cols` and the number of solutions of each row.
    fn each(&self, cols: &[usize], mut visit: impl FnMut(Row, Count)) -> Result<(), String> {
        fn each<C: Cells>(
            rows: &[(C, Count)],
            cols: &[usize],
            visit: &mut impl FnMut(Row, Count),
        ) -> Result<(), String> {
            for &(row, n) in rows {
                budget::check_row()?;
                visit(cols.iter().map(|&c| row.get(c)).collect(), n);
            }
            Ok(())
        }
        match self {
            Table::Narrow(rows) => each(rows, cols, &mut visit),
            Table::Wide(rows) => each(rows, cols, &mut visit),
        }
    }

    fn len(&self) -> usize {
        match self {
            Table::Narrow(rows) => rows.len(),
            Table::Wide(rows) => rows.len(),
        }
    }
}

/// Groups that only count solutions, or fold the distinct values of a variable.
pub(super) fn try_group(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Option<Bindings>, String> {
    if group_vars.len().max(aggregates.len()) > MAX_PARTS {
        return Ok(None);
    }
    let mut keep: Vec<Variable> = Vec::new();
    for v in group_vars {
        if !keep.contains(v) {
            keep.push(v.clone());
        }
    }
    // A pattern binds its variables in every solution, so `COUNT(?v)` counts all of them.
    let mut bound = Vec::new();
    let mut counted = Vec::new();
    let mut folded = Vec::new();
    for aggregate in aggregates {
        match &aggregate.1 {
            AggregateExpression::CountSolutions { distinct: false } => counted.push(None),
            AggregateExpression::FunctionCall {
                name: AggregateFunction::Count,
                expr: Expression::Variable(v),
                distinct,
            } => {
                if *distinct {
                    if !keep.contains(v) {
                        keep.push(v.clone());
                    }
                    counted.push(Some(folded.len()));
                    folded.push(aggregate.clone());
                } else {
                    bound.push(v);
                    counted.push(None);
                }
            }
            _ => return Ok(None),
        }
    }
    let Some((table, vars)) = solutions(graph, local, inner, &keep, &bound, false)? else {
        return Ok(None);
    };
    let col = |v: &Variable| vars.iter().position(|c| c == v).expect("a kept column");
    let group: Vec<usize> = group_vars.iter().map(col).collect();
    let out: Vec<Variable> = group_vars
        .iter()
        .chain(aggregates.iter().map(|(v, _)| v))
        .cloned()
        .collect();
    if folded.is_empty() && table.len() != 0 {
        let mut rows = Vec::with_capacity(table.len());
        table.each(&group, |mut row, n| {
            let n = value_to_id(graph, local, &Value::Num(Num::Int(n)));
            row.extend(std::iter::repeat_n(n, aggregates.len()));
            rows.push(row);
        })?;
        budget::check_with_width(rows.len(), out.len())?;
        return Ok(Some(Bindings::unsorted(out, rows)));
    }
    let all: Vec<usize> = (0..vars.len()).collect();
    let mut rows = Vec::with_capacity(table.len());
    table.each(&all, |row, _| rows.push(row))?;
    let b = Bindings::unsorted(vars.into_vec(), rows);
    if folded.len() == aggregates.len() || b.rows.is_empty() {
        return group_aggregate(graph, local, b, group_vars, aggregates).map(Some);
    }
    let mut totals: FxHashMap<Row, Count> = FxHashMap::default();
    let mut fits = true;
    table.each(&group, |row, n| {
        let total = totals.entry(row).or_insert(0);
        match total.checked_add(n) {
            Some(sum) => *total = sum,
            None => fits = false,
        }
    })?;
    if !fits {
        return Ok(None);
    }
    let grouped = group_aggregate(graph, local, b, group_vars, &folded)?;
    let rows = grouped.rows.iter().map(|row| {
        let (key, values) = row.split_at(group.len());
        let total = value_to_id(graph, local, &Value::Num(Num::Int(totals[key])));
        let cells = counted
            .iter()
            .map(|fold| fold.map_or(total, |i: usize| values[i]));
        key.iter().copied().chain(cells).collect()
    });
    let rows = rows.collect();
    Ok(Some(Bindings::unsorted(out, rows)))
}

/// `SELECT DISTINCT` without some of the variables of its pattern.
pub(super) fn try_distinct(
    graph: &Graph,
    local: &LocalVocab,
    inner: &GraphPattern,
) -> Result<Option<Bindings>, String> {
    let GraphPattern::Project { inner, variables } = inner else {
        return Ok(None);
    };
    let Some((table, vars)) = solutions(graph, local, inner, variables, &[], true)? else {
        return Ok(None);
    };
    let cols: Vec<usize> = variables
        .iter()
        .filter_map(|v| vars.iter().position(|c| c == v))
        .collect();
    let mut rows = Vec::with_capacity(table.len());
    table.each(&cols, |row, _| rows.push(row))?;
    Ok(Some(Bindings::unsorted(variables.clone(), rows)))
}
