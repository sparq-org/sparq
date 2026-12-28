//! First solutions of a large join before the join is done.
//!
//! [`try_emit`] pulls the seed scan in blocks, runs each block through a chain of index
//! probes and hands the solutions to the sink as they appear. No relation is materialised.
//! Design: `research/lazy-pull-incremental-emission.md`.
//!
//! **Admission is fail-closed.** `[Slice] [Distinct|Reduced] Project` over a union of
//! connected BGPs with simple filters is admitted, if the ordinary plan for each branch is a
//! seed scan followed by selective one-variable probes and the estimated result is large.
//! Everything else keeps the buffered evaluator, which is also the only path that can
//! return a small result in its usual order with a known length.
//!
//! **Order.** Solutions come out in seed-scan order, then in index order of each probe's
//! matches. Neither timing nor the number of threads affects it, so a query returns the same
//! bytes on every run over the same store. It can differ from the order of the buffered evaluator:
//! DISTINCT returns the same set, a plain SELECT the same multiset, and LIMIT/OFFSET the
//! same number of solutions out of the unsliced multiset.
//!
//! This is a child module of `exec` so that it can use the evaluator's private parts.

use super::*;
use sparq_core::store::Scan;
use std::borrow::Cow;
use std::ops::Range;

/// Rows of the first block. Small, as the first solutions wait for it.
const BLOCK_FIRST: usize = 1024;
/// Blocks grow fourfold up to this size, where the work per block hides its fixed costs.
const BLOCK_MAX: usize = 65_536;
/// Estimated solutions below which streaming cannot gain anything.
const MIN_ROWS: usize = 16_384;
/// Scan rows that cost as much as one lookup that has to search, decode or merge blocks.
const COPY_PROBE_COST: usize = 4 * sparq_core::compress::BLOCK;
/// Rows worth a pass on the worker pool. Only blocks of about full size are, because the
/// caller waits for the slowest worker after each one.
#[cfg(feature = "parallel")]
const PAR_ROWS: usize = PAR_THRESHOLD;
#[cfg(not(feature = "parallel"))]
const PAR_ROWS: usize = usize::MAX;
/// Rows that take as long to join and write as one lookup in a compressed or updated index.
const LOOKUP_WEIGHT: usize = 16;
/// Rows that take as long to join as one that DISTINCT or LIMIT left takes to write. Dropping
/// some rows of a full block does not make it too small for the pool.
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
        pub(crate) parallel_rows: usize,
    }

    #[derive(Clone, Copy, Default)]
    pub(crate) struct Stats {
        pub(crate) streamed: usize,
        pub(crate) blocks: usize,
        pub(crate) seed_rows: usize,
        pub(crate) range_joins: usize,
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
            seed_rows: 0,
            range_joins: 0,
            parallel: 0,
        }) };
    }

    pub(super) fn count(f: impl FnOnce(&mut Stats)) {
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
    Failed(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::Failed(e)
    }
}

/// Probes one pattern with the running rows on their single shared variable.
struct Step<'q, 'g> {
    id_pat: IdPattern,
    /// Column of the join variable in the incoming rows, and its position in the pattern.
    key: (usize, usize),
    /// Incoming columns that a later step, a filter or the projection still reads.
    keep: SmallVec<[usize; 4]>,
    keeps_all: bool,
    /// Pattern positions appended after them.
    new: SmallVec<[usize; 2]>,
    filter: Option<(usize, ScanCmp<'q>)>,
    est: usize,
    /// Incoming rows so far, and outgoing rows charged to the budget.
    probed: usize,
    produced: usize,
    /// The whole pattern ordered by the join key, once that is cheaper than separate lookups.
    range: Option<Scan<'g>>,
    no_range: bool,
}

struct Branch<'q, 'g> {
    /// `None` if a constant is not in the graph, so that nothing matches.
    seed: Option<Seed<'q>>,
    steps: Vec<Step<'q, 'g>>,
    residual: Vec<Expression>,
    /// Columns after the last step.
    vars: Vec<Variable>,
    est: f64,
}

struct Seed<'q> {
    id_pat: IdPattern,
    positions: SmallVec<[usize; 3]>,
    sort: Option<usize>,
    filter: Option<(usize, ScanCmp<'q>)>,
}

/// Streams the SELECT to `emit` and returns `true`, or returns `false` without calling it
/// if the buffered evaluator has to answer. An error can follow chunks that were already
/// emitted, as for every streamed result.
pub(super) fn try_emit(
    graph: &Graph,
    pattern: &GraphPattern,
    flush: usize,
    emit: &mut dyn FnMut(String) -> ControlFlow<()>,
) -> Result<bool, String> {
    let config = testing::CONFIG.get();
    if !config.enabled
        || graph.store().len() < config.min_rows
        || trace::enabled()
        || view::default_is_empty()
        || budget::evaluation_capacity_active()
    {
        return Ok(false);
    }
    // The recorder needs whole scans in their usual plan.
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return Ok(false);
    }
    let (slice, body) = match pattern {
        GraphPattern::Slice {
            inner,
            start,
            length,
        } => ((*start, *length), inner.as_ref()),
        other => ((0, None), other),
    };
    let limit = slice.1.unwrap_or(usize::MAX);
    if slice.0.saturating_add(limit) < config.min_rows {
        return Ok(false);
    }
    // REDUCED permits duplicates, and the buffered evaluator keeps them all.
    let (distinct, body) = match body {
        GraphPattern::Distinct { inner } => (true, inner.as_ref()),
        GraphPattern::Reduced { inner } => (false, inner.as_ref()),
        other => (false, other),
    };
    let GraphPattern::Project { inner, variables } = body else {
        return Ok(false);
    };
    // One distinct column can usually be read off an index without any join.
    if distinct && variables.len() < 2 {
        return Ok(false);
    }
    let mut leaves = Vec::new();
    collect_union_branches(inner, &mut leaves);
    let Some(groups) = leaves
        .into_iter()
        .map(scan_conjunction)
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    // Most queries are lookups that start from a few known triples. Spare them the planning.
    if groups
        .iter()
        .all(|(patterns, _)| starts_small(graph, patterns, config.min_rows))
    {
        return Ok(false);
    }
    let plain = groups.len() == 1 && !distinct && slice == (0, None);
    let alone = (groups.len() == 1).then_some(config.min_rows);
    let mut branches = Vec::with_capacity(groups.len());
    for (patterns, filters) in &groups {
        let Some(branch) = plan_branch(graph, patterns, filters, variables, plain, alone)? else {
            return Ok(false);
        };
        branches.push(branch);
    }
    // The caps see the whole result, so that all pages of one size are answered in one order.
    let est = branches.iter().map(|b| b.est).sum::<f64>() as usize;
    if est.min(limit) < config.min_rows || !budget::fits(est, variables.len()) {
        return Ok(false);
    }
    testing::count(|s| s.streamed += 1);

    let vars: Vec<Variable> = variables
        .iter()
        .filter(|v| !v.as_str().starts_with(BNODE_VAR_PREFIX))
        .cloned()
        .collect();
    let mut sink = Sink {
        flush,
        emit,
        text: json_layout(&vars, |_| None).0,
        found: 0,
        written: 0,
        seen: distinct.then(Seen::default),
        skip: slice.0,
        remaining: limit,
        block: config.block_first.max(1),
        block_max: config.block_max.max(1),
        pool: Pool::default(),
    };
    let local = LocalVocab::for_dataset(graph);
    let end = branches.iter_mut().try_for_each(|b| {
        let out = Output {
            graph,
            local: &local,
            vars: &b.vars,
            residual: &b.residual,
            cols: json_layout(&vars, |v| b.vars.iter().position(|x| x == v)).1,
            project: vars
                .iter()
                .map(|v| b.vars.iter().position(|x| x == v))
                .collect(),
        };
        b.seed
            .as_ref()
            .map_or(Ok(()), |seed| run_seed(&mut sink, &out, seed, &mut b.steps))
    });
    match end {
        Ok(()) | Err(Stop::Full) => {
            // Never close a document that was cut short by the budget.
            budget::check(sink.written)?;
            sink.text.push_str("]}}");
            let _ = (sink.emit)(sink.text);
            Ok(true)
        }
        Err(Stop::Gone) => Ok(true),
        Err(Stop::Failed(e)) => Err(e),
    }
}

/// Whether a pattern with constants matches so little that `min_rows` solutions are unlikely.
/// Needs one estimate at most for a typical lookup, and none if every pattern is one.
fn starts_small(graph: &Graph, patterns: &[TriplePattern], min_rows: usize) -> bool {
    let constant =
        |t: &TermPattern| !matches!(t, TermPattern::Variable(_) | TermPattern::BlankNode(_));
    let mut anchored = patterns.iter().filter(|tp| {
        constant(&tp.subject)
            || (constant(&tp.object) && matches!(tp.predicate, NamedNodePattern::NamedNode(_)))
    });
    anchored.clone().count() == patterns.len()
        || anchored.any(|tp| {
            prepare_bgp(graph, std::slice::from_ref(tp)).is_ok_and(|p| p[0].est <= min_rows / 1024)
        })
}

/// Filters whose cost and result depend on their own row alone. A positive equality
/// on a variable is left out because it can seed a much cheaper plan. Collects the variables
/// that are read.
fn plain_test(e: &Expression, read: &mut FxHashSet<Variable>) -> bool {
    use spargebra::algebra::Function as F;
    use Expression as E;
    match e {
        E::NamedNode(_) | E::Literal(_) => true,
        E::Variable(v) | E::Bound(v) => {
            read.insert(v.clone());
            true
        }
        E::Not(a) => match a.as_ref() {
            E::Equal(a, b) => plain_test(a, read) && plain_test(b, read),
            a => plain_test(a, read),
        },
        E::Equal(a, b) if [a, b].iter().any(|e| matches!(***e, E::Variable(_))) => false,
        E::UnaryPlus(a) | E::UnaryMinus(a) => plain_test(a, read),
        E::And(a, b)
        | E::Or(a, b)
        | E::Equal(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => plain_test(a, read) && plain_test(b, read),
        E::FunctionCall(F::Regex, _) if cfg!(not(feature = "regex")) => false,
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
                    | F::Regex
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
            ) && args.iter().all(|a| plain_test(a, read))
        }
        _ => false,
    }
}

/// The pattern order of the ordinary plan if the cost-based planner supplies one.
/// `Err` means that its plan is not a chain from the smallest pattern.
#[cfg(feature = "dp-planner")]
fn planned_order(
    graph: &Graph,
    prepared: &[Prepared],
    plain: Option<&[Variable]>,
) -> Result<Option<Vec<usize>>, ()> {
    use crate::dp::JoinTree::{self, Join, Leaf};
    fn chain(tree: &JoinTree, prepared: &[Prepared], order: &mut Vec<usize>) -> Result<(), ()> {
        let Join(l, r) = tree else { return Err(()) };
        match (l.as_ref(), r.as_ref()) {
            (Leaf(i), Leaf(j)) => {
                let swap = prepared[*j].est < prepared[*i].est;
                order.extend(if swap { [*j, *i] } else { [*i, *j] });
            }
            (Leaf(i), child) | (child, Leaf(i)) => {
                chain(child, prepared, order)?;
                order.push(*i);
            }
            _ => return Err(()),
        }
        Ok(())
    }
    let Some(cfg) = crate::dp::active() else {
        return Ok(None);
    };
    let Some((tree, _, access)) = plan_bgp_dp(graph, prepared, cfg, plain) else {
        return Ok(None);
    };
    let tree = match access {
        #[cfg(feature = "parallel")]
        DpAccess::Sparse(sparse) => sparse,
        _ => tree,
    };
    let mut order = Vec::with_capacity(prepared.len());
    chain(&tree, prepared, &mut order)?;
    let least = prepared[goo_seed(prepared)].est;
    if prepared[order[0]].est == least {
        Ok(Some(order))
    } else {
        Err(())
    }
}

/// Admits a branch whose ordinary plan is a scan followed by probes that read far less than
/// a scan of their pattern. `alone` branches must have at least one large pattern.
fn plan_branch<'q, 'g>(
    graph: &Graph,
    patterns: &[TriplePattern],
    filters: &'q [Expression],
    select: &[Variable],
    _plain: bool,
    alone: Option<usize>,
) -> Result<Option<Branch<'q, 'g>>, String> {
    if patterns.is_empty()
        || patterns.iter().any(has_quoted_triple_term)
        || !bgp_uses_binary(patterns)
    {
        return Ok(None);
    }
    if !filters
        .iter()
        .all(|f| plain_test(f, &mut FxHashSet::default()))
    {
        return Ok(None);
    }
    let prepared = prepare_bgp(graph, patterns)?;
    if alone.is_some_and(|min| prepared.iter().all(|p| p.est < min)) {
        return Ok(None);
    }
    let (pat_filters, residual) = split_sargable(graph, patterns, filters);
    let mut read: FxHashSet<Variable> = select.iter().cloned().collect();
    for f in &residual {
        plain_test(f, &mut read);
    }
    if prepared.iter().any(|p| p.unsatisfiable) {
        return Ok(Some(Branch {
            seed: None,
            steps: Vec::new(),
            residual,
            vars: Vec::new(),
            est: 0.0,
        }));
    }
    if prepared.iter().any(|p| !distinct_pattern_vars(&p.pos_vars)) {
        return Ok(None);
    }
    #[cfg(feature = "cluster-materialize")]
    if crate::cluster::detect(&prepared, crate::cluster::active_thresholds(), |i| {
        pat_filters[i].is_some()
    })
    .is_some()
    {
        return Ok(None);
    }
    #[allow(unused_mut)]
    let mut other = false;
    #[cfg(feature = "dp-planner")]
    let fixed = {
        // The conditions of `select_bindings` for its indexed plans.
        let indexed = _plain
            && filters.is_empty()
            && patterns.len() >= 3
            && !budget::working_set_limited()
            && (!budget::active() || !graph.store().has_overlay());
        match planned_order(graph, &prepared, indexed.then_some(select)) {
            Ok(order) => order,
            Err(()) => {
                other = true;
                None
            }
        }
    };
    #[cfg(not(feature = "dp-planner"))]
    let fixed: Option<Vec<usize>> = None;

    let n = prepared.len();
    let mut order = Vec::with_capacity(n);
    order.push(fixed.as_ref().map_or_else(|| goo_seed(&prepared), |o| o[0]));
    let mut card = prepared[order[0]].est as f64;
    let mut ndv = FxHashMap::default();
    let mut cs = CsCtx::new(&prepared);
    let mut done = vec![false; n];
    let mut probes = 0.0;
    let mut cards = Vec::with_capacity(n);
    loop {
        let last = order[order.len() - 1];
        done[last] = true;
        cs.note_done(last);
        record_pattern_ndv(graph, &prepared, last, card, &mut ndv, &cs);
        if order.len() == n {
            break;
        }
        // With a planned order, leave the greedy step a single candidate to estimate.
        let (i, next, connected) = match &fixed {
            Some(fixed) => {
                let mut others = vec![true; n];
                others[fixed[order.len()]] = false;
                goo_pick(graph, &prepared, &others, &ndv, card, &cs)
            }
            None => goo_pick(graph, &prepared, &done, &ndv, card, &cs),
        };
        if !connected || !prepared[i].prefer_bind(card as usize) {
            return Ok(None);
        }
        probes += card * BIND_PROBE_COST as f64;
        card = next;
        cards.push(card);
        order.push(i);
    }
    // Any other plan has a join that starts without the smallest pattern, so it reads one of
    // the others in full. All the probes together must cost less than that.
    if other && order[1..].iter().any(|&i| probes >= prepared[i].est as f64) {
        return Ok(None);
    }

    let seed = &prepared[order[0]];
    let filter = pat_filters[order[0]];
    let needed = |v: &Variable, at: usize| {
        read.contains(v)
            || order[at + 1..]
                .iter()
                .any(|&j| prepared[j].var_pos(v).is_some())
    };
    let positions: SmallVec<[usize; 3]> = (0..3)
        .filter(|&p| seed.pos_vars[p].as_ref().is_some_and(|v| needed(v, 0)))
        .collect();
    let mut vars: Vec<Variable> = positions
        .iter()
        .filter_map(|&p| seed.pos_vars[p].clone())
        .collect();
    let mut steps = Vec::with_capacity(n - 1);
    for (at, &i) in order.iter().enumerate().skip(1) {
        let p = &prepared[i];
        let mut shared = vars
            .iter()
            .enumerate()
            .filter_map(|(c, v)| Some((c, p.var_pos(v)?)));
        let (Some(key), None) = (shared.next(), shared.next()) else {
            return Ok(None);
        };
        let keep: SmallVec<[usize; 4]> =
            (0..vars.len()).filter(|&c| needed(&vars[c], at)).collect();
        let new: SmallVec<[usize; 2]> = (0..3)
            .filter(|&q| q != key.1 && p.pos_vars[q].as_ref().is_some_and(|v| needed(v, at)))
            .collect();
        let keeps_all = keep.len() == vars.len();
        vars = keep.iter().map(|&c| vars[c].clone()).collect();
        vars.extend(new.iter().filter_map(|&q| p.pos_vars[q].clone()));
        // The buffered evaluator refuses a relation over a cap before it sends anything.
        if !budget::fits(cards[at - 1] as usize, vars.len()) {
            return Ok(None);
        }
        steps.push(Step {
            id_pat: p.id_pat,
            key,
            keep,
            keeps_all,
            new,
            filter: pat_filters[i],
            est: p.est,
            probed: 0,
            produced: 0,
            range: None,
            no_range: false,
        });
    }
    let seed = Seed {
        id_pat: seed.id_pat,
        positions,
        sort: goo_seed_sort(&prepared, order[0], filter.map(|(c, _)| c)),
        filter,
    };
    Ok(Some(Branch {
        seed: Some(seed),
        steps,
        residual,
        vars,
        est: card,
    }))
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

    /// Runs `work` on consecutive parts of `range` and hands the results to `take` in order.
    /// The parts run on the pool if `range` is worth it, counting `weight` for each item.
    /// Otherwise the caller runs parts of `serial` items, each after the previous was taken.
    fn run<T: Send>(
        &mut self,
        range: Range<usize>,
        weight: usize,
        serial: usize,
        work: impl Fn(Range<usize>) -> Result<T, String> + Sync,
        mut take: impl FnMut(T) -> Result<(), Stop>,
    ) -> Result<(), Stop> {
        #[cfg(feature = "parallel")]
        if range.len().saturating_mul(weight) >= testing::CONFIG.get().parallel_rows
            && range.len() > 1
            && self.has_room()
        {
            use rayon::prelude::*;
            testing::count(|s| s.parallel += 1);
            let limits = budget::snapshot();
            let size = range.len().div_ceil(rayon::current_num_threads() * 4);
            let parts: Vec<Result<T, String>> = (0..range.len().div_ceil(size))
                .into_par_iter()
                .map(|i| {
                    limits.worker_check(0)?;
                    let start = range.start + i * size;
                    Ok(work(start..range.end.min(start + size)))
                })
                .collect::<Result<_, _>>()
                .unwrap_or_else(budget::failed_worker_rows);
            budget::check(0)?;
            return parts.into_iter().try_for_each(|part| take(part?));
        }
        let _ = weight;
        let mut start = range.start;
        while start < range.end {
            budget::check(0)?;
            let end = range.end.min(start.saturating_add(serial));
            take(work(start..end)?)?;
            start = end;
        }
        Ok(())
    }
}

/// Pulls the seed scan block by block. Later parts of the index are not read, decoded or
/// merged with pending updates until every solution of the earlier blocks is out.
fn run_seed<'g>(
    sink: &mut Sink<'_>,
    out: &Output<'_, 'g>,
    seed: &Seed<'_>,
    steps: &mut [Step<'_, 'g>],
) -> Result<(), Stop> {
    const POLL: usize = 4096;
    let graph = out.graph;
    let mut rows: Vec<Row> = Vec::new();
    let mut pulled = 0;
    let mut result: Result<(), Stop> = Ok(());
    let _ = graph.store().scan_batches(&seed.id_pat, seed.sort, |scan| {
        let (_, hits) = pruned_scan_rows(&scan, &seed.id_pat, seed.filter);
        // A pruned batch has no rows, but it still took time to read.
        let parts = hits.chunks(POLL).chain(hits.is_empty().then_some(hits));
        result = parts.into_iter().try_for_each(|part| {
            budget::check(0)?;
            for row in part {
                pulled += 1;
                let spo = scan.to_spo(row);
                if !seed
                    .filter
                    .is_none_or(|(pos, cmp)| cmp.test_id(graph, spo[pos]))
                {
                    continue;
                }
                rows.push(seed.positions.iter().map(|&p| spo[p]).collect());
                if rows.len() >= sink.block {
                    testing::count(|s| s.seed_rows += std::mem::take(&mut pulled));
                    let next = Vec::with_capacity(rows.len());
                    run_steps(sink, out, steps, std::mem::replace(&mut rows, next))?;
                }
            }
            Ok(())
        });
        if result.is_ok() {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    });
    result?;
    testing::count(|s| s.seed_rows += pulled);
    run_steps(sink, out, steps, rows)
}

/// Runs `rows` through the remaining steps, depth first. The matches of a block are
/// materialised one window at a time, so a key with a huge fan-out neither delays the
/// solutions before it nor needs memory for all of its own.
fn run_steps<'g>(
    sink: &mut Sink<'_>,
    out: &Output<'_, 'g>,
    steps: &mut [Step<'_, 'g>],
    rows: Vec<Row>,
) -> Result<(), Stop> {
    if rows.is_empty() {
        return Ok(());
    }
    let Some((step, rest)) = steps.split_first_mut() else {
        return sink.finish(out, 0..rows.len(), |r| rows[r].to_vec(), |_| Ok(()));
    };
    let graph = out.graph;
    let width = step.keep.len() + step.new.len();
    let mut at = 0;
    while at < rows.len() {
        budget::check(0)?;
        let input = &rows[at..rows.len().min(at + sink.block)];
        step.open_range(graph, input.len());
        let found = step.locate(&mut sink.pool, graph, input, sink.block_max)?;
        let (runs, used) = Step::runs(input, &found);
        let total = runs.last().map_or(0, |r| r.end);
        let mut produced = step.produced;
        // Charge what the buffered plan would hold, so that the caps keep their meaning.
        let mut charge = |rows: usize| {
            produced += rows;
            budget::check_with_width(produced, width)
        };
        let expand = |r| step.expand(graph, &runs, r);
        let mut lo = 0;
        while lo < total {
            let hi = total.min(lo + sink.block);
            if rest.is_empty() {
                sink.finish(out, lo..hi, expand, &mut charge)?;
            } else {
                let mut next: Vec<Row> = Vec::new();
                sink.pool.run(
                    lo..hi,
                    1,
                    usize::MAX,
                    |r| Ok(expand(r)),
                    |mut part| {
                        if next.is_empty() {
                            next = part;
                            next.reserve(hi - lo - next.len());
                        } else {
                            next.append(&mut part);
                        }
                        Ok(())
                    },
                )?;
                charge(next.len())?;
                run_steps(sink, out, rest, next)?;
            }
            lo = hi;
        }
        step.produced = produced;
        step.probed += used;
        at += used;
    }
    Ok(())
}

/// Where the matches of a block are.
enum Found<'s, 'g> {
    /// The span of each row in the open range.
    Spans(&'s Scan<'g>, Vec<(usize, usize)>),
    Lookups(Vec<Lookups<'g>>),
}

/// The lookups for `rows` consecutive rows, and the lookup of each row that was reached.
struct Lookups<'g> {
    rows: usize,
    scans: Vec<Scan<'g>>,
    slots: Vec<usize>,
}

/// All matches of one incoming row. `end` is the exclusive position of its last match in
/// the output of the block, before the step's own filter.
struct Run<'s> {
    end: usize,
    row: &'s Row,
    order: [usize; 3],
    matches: &'s [[Id; 3]],
}

impl<'g> Step<'_, 'g> {
    /// A raw index can be searched in place. Compressed blocks and pending updates have to
    /// be decoded or merged first, which pays off once the lookups would cost as much.
    fn open_range(&mut self, graph: &'g Graph, incoming: usize) {
        if self.range.is_some() || self.no_range {
            return;
        }
        let store = graph.store();
        let copies = store.is_compressed() || store.has_overlay();
        if copies {
            if (self.probed + incoming).saturating_mul(COPY_PROBE_COST) < self.est {
                return;
            }
            // The copy counts as working memory.
            if !budget::fits(self.est, 3) {
                self.no_range = true;
                return;
            }
        }
        let scan = store.scan_sorted(&self.id_pat, self.key.1);
        // A compact index may not have the order. The lookups always work.
        if scan.perm.order()[self.lead()] == self.key.1 {
            testing::count(|s| s.range_joins += 1);
            self.range = Some(scan);
        } else {
            self.no_range = true;
        }
    }

    /// Column of the join key in the range: the first one after the constants.
    fn lead(&self) -> usize {
        self.id_pat.iter().flatten().count()
    }

    /// Finds the matches of `rows`, or of a prefix if separate lookups have to copy about
    /// `copies` rows for it.
    fn locate<'s>(
        &'s self,
        pool: &mut Pool,
        graph: &'g Graph,
        rows: &[Row],
        copies: usize,
    ) -> Result<Found<'s, 'g>, Stop> {
        let all = 0..rows.len();
        if let Some(scan) = &self.range {
            let mut spans = Vec::with_capacity(rows.len());
            let seek = |r| Ok(self.seek_all(&scan.rows, &rows[r]));
            pool.run(all, 1, usize::MAX, seek, |part| {
                spans.extend(part);
                Ok(())
            })?;
            return Ok(Found::Spans(scan, spans));
        }
        let mut lookups = Vec::new();
        let look_up = |r: Range<usize>| {
            let copies = copies * r.len() / rows.len();
            Ok(self.look_up(graph, &rows[r], copies))
        };
        pool.run(all, LOOKUP_WEIGHT, usize::MAX, look_up, |part| {
            lookups.push(part);
            Ok(())
        })?;
        budget::check(0)?;
        Ok(Found::Lookups(lookups))
    }

    /// Looks up each key once, until more than `copies` rows had to be decoded or merged.
    fn look_up(&self, graph: &'g Graph, rows: &[Row], copies: usize) -> Lookups<'g> {
        let mut found: FxHashMap<Id, usize> = FxHashMap::default();
        let mut scans = Vec::new();
        let mut slots = Vec::with_capacity(rows.len());
        let mut copied = 0;
        for (i, row) in rows.iter().enumerate() {
            if copied > copies || (i & 1023 == 0 && budget::exhausted(0)) {
                break;
            }
            let id = row[self.key.0];
            slots.push(*found.entry(id).or_insert_with(|| {
                let mut bound = self.id_pat;
                bound[self.key.1] = Some(id);
                let scan = graph.store().scan(&bound);
                if matches!(scan.rows, Cow::Owned(_)) {
                    copied += scan.rows.len();
                }
                scans.push(scan);
                scans.len() - 1
            }));
        }
        Lookups {
            rows: rows.len(),
            scans,
            slots,
        }
    }

    /// The matches of each row of the prefix of `rows` that was found, and its length.
    fn runs<'s>(rows: &'s [Row], found: &'s Found<'_, 'g>) -> (Vec<Run<'s>>, usize) {
        let mut runs = Vec::with_capacity(rows.len());
        let mut end = 0;
        let mut push = |row, matches: &'s [[Id; 3]], order| {
            if !matches.is_empty() {
                end += matches.len();
                runs.push(Run {
                    end,
                    row,
                    order,
                    matches,
                });
            }
        };
        match found {
            Found::Spans(scan, spans) => {
                for (row, &(lo, hi)) in rows.iter().zip(spans) {
                    push(row, &scan.rows[lo..hi], scan.perm.order());
                }
                (runs, rows.len())
            }
            Found::Lookups(parts) => {
                let mut used = 0;
                for part in parts {
                    for (row, &slot) in rows[used..].iter().zip(&part.slots) {
                        push(row, &part.scans[slot].rows, part.scans[slot].perm.order());
                    }
                    used += part.slots.len();
                    // The rows behind a gap are looked up again.
                    if part.slots.len() < part.rows {
                        break;
                    }
                }
                (runs, used)
            }
        }
    }

    /// The span of each row's key in `data`, found in key order with one moving cursor.
    fn seek_all(&self, data: &[[Id; 3]], rows: &[Row]) -> Vec<(usize, usize)> {
        let col = self.lead();
        let mut keys: Vec<(Id, u32)> = rows
            .iter()
            .zip(0..)
            .map(|(r, i)| (r[self.key.0], i))
            .collect();
        if !keys.is_sorted() {
            keys.sort_unstable();
        }
        let mut spans = vec![(0, 0); rows.len()];
        let mut cursor = 0;
        for same in keys.chunk_by(|a, b| a.0 == b.0) {
            let id = same[0].0;
            cursor += bind_seek(&data[cursor..], col, id);
            let Some(first) = data.get(cursor) else { break };
            if first[col] != id {
                continue;
            }
            let end = cursor + equal_run_len(&data[cursor..], |r| r[col] == id);
            for &(_, i) in same {
                spans[i as usize] = (cursor, end);
            }
            cursor = end;
        }
        spans
    }

    /// Materialises the matches at `window` of the block's output.
    fn expand(&self, graph: &Graph, runs: &[Run<'_>], window: Range<usize>) -> Vec<Row> {
        let mut out = Vec::with_capacity(window.len());
        let mut at = window.start;
        for run in &runs[runs.partition_point(|r| r.end <= at)..] {
            if at >= window.end {
                break;
            }
            let start = run.end - run.matches.len();
            let stop = window.end.min(run.end);
            // Slot of a pattern position in the stored row.
            let slot = |p: usize| {
                if run.order[0] == p {
                    0
                } else if run.order[1] == p {
                    1
                } else {
                    2
                }
            };
            let kept: Cow<'_, Row> = if self.keeps_all {
                Cow::Borrowed(run.row)
            } else {
                Cow::Owned(self.keep.iter().map(|&c| run.row[c]).collect())
            };
            let new: SmallVec<[usize; 2]> = self.new.iter().map(|&p| slot(p)).collect();
            let filter = self.filter.map(|(p, cmp)| (slot(p), cmp));
            let mut values = [NO_ID; 2];
            let values = &mut values[..new.len()];
            for hit in &run.matches[at - start..stop - start] {
                if !filter.is_none_or(|(c, cmp)| cmp.test_id(graph, hit[c])) {
                    continue;
                }
                for (value, &c) in values.iter_mut().zip(&new) {
                    *value = hit[c];
                }
                sjoin::bind_combine_rows(std::slice::from_ref(kept.as_ref()), values, &mut out);
            }
            at = stop;
        }
        out
    }
}

/// First-seen solutions. Most DISTINCT projections have two columns.
#[derive(Default)]
struct Seen {
    pairs: FxHashSet<(Id, Id)>,
    wide: FxHashSet<Row>,
}

impl Seen {
    fn insert(&mut self, row: &Row, project: &[Option<usize>]) -> bool {
        let cell = |c: &Option<usize>| c.map_or(NO_ID, |c| row[c]);
        match project {
            [a, b] => self.pairs.insert((cell(a), cell(b))),
            _ => self.wide.insert(project.iter().map(cell).collect()),
        }
    }
}

/// The output of a branch, as the workers see it.
struct Output<'a, 'g> {
    graph: &'g Graph,
    local: &'a LocalVocab<'g>,
    /// Layout of the joined rows.
    vars: &'a [Variable],
    residual: &'a [Expression],
    /// The escaped keys with their columns.
    cols: Vec<(String, usize)>,
    /// The columns of the projection, including unbound ones.
    project: Vec<Option<usize>>,
}

impl Output<'_, '_> {
    fn filter(&self, rows: Vec<Row>) -> Result<Vec<Row>, String> {
        if self.residual.is_empty() {
            return Ok(rows);
        }
        // Filters do not bind anything, so the rows hold store ids only.
        let mut b = Bindings::unsorted(self.vars.to_vec(), rows);
        for f in self.residual {
            apply_filter(self.graph, self.local, &mut b, f)?;
        }
        Ok(b.rows)
    }

    /// Every branch binds all of its columns, so only the keys in `cols` are written.
    fn write(&self, rows: &[Row]) -> String {
        let mut text = String::new();
        let mut recent = [None; RECENT_TERMS];
        for (i, row) in rows.iter().enumerate() {
            if i != 0 {
                text.push(',');
            }
            write_bound_row(self.graph, &self.cols, row, &mut text, &mut recent);
        }
        text
    }
}

/// Applies the solution modifiers and hands the text to the consumer.
struct Sink<'a> {
    flush: usize,
    emit: &'a mut dyn FnMut(String) -> ControlFlow<()>,
    /// Text not yet handed over.
    text: String,
    /// DISTINCT: solutions of all branches so far, including repeated and skipped ones.
    found: usize,
    written: usize,
    seen: Option<Seen>,
    skip: usize,
    remaining: usize,
    block: usize,
    block_max: usize,
    pool: Pool,
}

impl Sink<'_> {
    /// Finishes the solutions in `window` of a block, which `source` produces part by part.
    /// `charge` sees the number of solutions in each part before its residual filters.
    fn finish(
        &mut self,
        out: &Output<'_, '_>,
        window: Range<usize>,
        source: impl Fn(Range<usize>) -> Vec<Row> + Sync,
        mut charge: impl FnMut(usize) -> Result<(), String>,
    ) -> Result<(), Stop> {
        testing::count(|s| s.blocks += 1);
        self.block = self.block.saturating_mul(4).min(self.block_max);
        let mut pool = std::mem::take(&mut self.pool);
        // Where every solution is wanted, the thread that finds it can also write it.
        let all = self.seen.is_none() && self.skip == 0 && self.remaining >= window.len();
        let mut rows = Vec::new();
        let join = |r| {
            let rows = source(r);
            let matched = rows.len();
            let rows = out.filter(rows)?;
            let text = if all { out.write(&rows) } else { String::new() };
            Ok((
                matched,
                rows.len(),
                text,
                if all { Vec::new() } else { rows },
            ))
        };
        pool.run(
            window,
            1,
            WRITE_ROWS,
            join,
            |(matched, n, text, mut part)| {
                charge(matched)?;
                if all {
                    self.remaining -= n;
                    return self.push(n, &text);
                }
                if let Some(seen) = &mut self.seen {
                    // The set also holds the solutions that OFFSET skips. The buffered
                    // evaluator counts the repeated ones as well.
                    self.found += n;
                    budget::check_with_width(self.found, out.project.len())?;
                    part.retain(|row| seen.insert(row, &out.project));
                }
                let skip = self.skip.min(part.len());
                self.skip -= skip;
                let n = (part.len() - skip).min(self.remaining);
                self.remaining -= n;
                rows.extend(part.drain(skip..skip + n));
                Ok(())
            },
        )?;
        let write = |r: Range<usize>| Ok((r.len(), out.write(&rows[r])));
        pool.run(
            0..rows.len(),
            WRITE_WEIGHT,
            WRITE_ROWS,
            write,
            |(n, text)| self.push(n, &text),
        )?;
        self.pool = pool;
        if self.remaining == 0 {
            Err(Stop::Full)
        } else {
            Ok(())
        }
    }

    /// Appends the text of `n` solutions and hands it over once a chunk is full.
    fn push(&mut self, n: usize, text: &str) -> Result<(), Stop> {
        if n == 0 {
            return Ok(());
        }
        if self.written != 0 {
            self.text.push(',');
        }
        self.text.push_str(text);
        self.written += n;
        if self.text.len() < self.flush {
            return Ok(());
        }
        budget::check(self.written)?;
        if (self.emit)(std::mem::take(&mut self.text)).is_break() {
            return Err(Stop::Gone);
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "parallel"))]
mod tests {
    use super::*;

    /// A cancellation that only one poll can see must end the stream, whichever poll that is.
    #[test]
    fn no_poll_of_a_streamed_join_loses_a_cancellation() {
        let nt: String = (0..400)
            .map(|d| {
                format!(
                    "<urn:t{0}> <urn:in> <urn:f> .\n<urn:d{d}> <urn:topic> <urn:t{0}> .\n",
                    d % 40
                )
            })
            .collect();
        let query = "SELECT ?t ?d { ?t <urn:in> ?f . ?d <urn:topic> ?t }";
        let raw = Graph::load_str(&nt, "ntriples").unwrap();
        let compressed = Graph::load_str_compressed(&nt, "ntriples").unwrap();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| {
            testing::CONFIG.set(testing::Config {
                enabled: true,
                block_first: 8,
                block_max: 32,
                min_rows: 0,
                parallel_rows: 1,
            });
            for graph in [&raw, &compressed] {
                testing::STATS.take();
                for after in 0..60 {
                    budget::with_worker_pulse(after, |limits| {
                        let mut text = String::new();
                        let result =
                            crate::query_json_stream_with_budget(graph, query, limits, |chunk| {
                                text.push_str(&chunk);
                                ControlFlow::Continue(())
                            });
                        assert_eq!(
                            result.unwrap_err(),
                            "query budget exceeded (cancelled)",
                            "poll {after}"
                        );
                        assert!(!text.ends_with("]}}"));
                    });
                }
                assert!(testing::STATS.get().parallel > 100);
            }
        });
    }
}
