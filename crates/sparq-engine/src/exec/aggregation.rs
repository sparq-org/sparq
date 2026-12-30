use super::*;
use computed_strings::Positions;
use rustc_hash::FxBuildHasher;
use std::borrow::Cow;
use std::hash::BuildHasher;

// ---- Aggregation --------------------------------------------------------------

/// Group row indexes by their group-key, preserving FIRST-SEEN order: `order[i]` is the i-th
/// distinct key in row order and `members[i]` its row indexes (ascending). Above PAR_THRESHOLD the
/// build is radix-partitioned (Tier-1 of research/parallelism-scaling.md): a parallel pass tags
/// each row with its key-hash partition, each partition then builds its private map lock-free
/// (within a partition rows are scanned in ascending index, so a group's first row IS its min),
/// and the global first-seen order is re-imposed by sorting groups on min row index — exactly the
/// serial first-seen order, so output stays byte-identical.
/// `key_cols[i]` is the bindings column for the i-th GROUP BY variable, or `None` when that
/// variable is never bound (no column) — its key id is then `NO_ID` (unbound) for every row.
pub(super) fn build_groups(b: &Bindings, key_cols: &[Option<usize>]) -> Result<(Vec<Key>, Vec<Vec<usize>>), String> {
    let cost = budget::rows_for(key_cols.len());
    #[cfg(feature = "parallel")]
    if b.rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active() {
        use rayon::prelude::*;
        use std::hash::{Hash, Hasher};
        const P: usize = 64;
        let limits = budget::snapshot();
        let rows_per_check = (4096 / cost).max(1);
        let stopped = |cause| budget::worker_failed(crate::QueryFailure::Budget(cause));
        // Pass 1 (parallel): partition tag per row.
        let parts: Vec<u8> = b
            .rows
            .par_iter()
            .enumerate()
            .map(|(ri, row)| {
                if ri % rows_per_check == 0 {
                    limits.worker_check(0)?;
                }
                let mut h = rustc_hash::FxHasher::default();
                for &c in key_cols {
                    c.map(|i| row[i]).unwrap_or(NO_ID).hash(&mut h);
                }
                Ok((h.finish() % P as u64) as u8)
            })
            .collect::<Result<_, _>>()
            .map_err(stopped)?;
        // Pass 2 (parallel over partitions): private per-partition group builds. Each partition
        // scans the cheap tag vector and only constructs keys for its own rows.
        let per: Vec<Vec<(Key, usize, Vec<usize>)>> = (0..P)
            .into_par_iter()
            .map(|p| {
                let mut idx: FxHashMap<Key, usize> = FxHashMap::default();
                let mut out: Vec<(Key, usize, Vec<usize>)> = Vec::new(); // (key, min_ri, members)
                for (ri, row) in b.rows.iter().enumerate() {
                    if ri % rows_per_check == 0 {
                        limits.worker_check(0)?;
                    }
                    if parts[ri] as usize != p {
                        continue;
                    }
                    let key: Key = key_cols.iter().map(|&c| c.map(|i| row[i]).unwrap_or(NO_ID)).collect();
                    match idx.get(&key) {
                        Some(&i) => out[i].2.push(ri),
                        None => {
                            idx.insert(key.clone(), out.len());
                            out.push((key, ri, vec![ri]));
                        }
                    }
                }
                Ok(out)
            })
            .collect::<Result<_, _>>()
            .map_err(stopped)?;
        // Pass 3: merge + re-impose the global first-seen order via min row index.
        let mut all: Vec<(Key, usize, Vec<usize>)> = per.into_iter().flatten().collect();
        all.par_sort_unstable_by_key(|&(_, min_ri, _)| min_ri);
        return Ok(all.into_iter().map(|(k, _, m)| (k, m)).unzip());
    }
    let mut idx: FxHashMap<Key, usize> = FxHashMap::default();
    let mut order: Vec<Key> = Vec::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (ri, row) in b.rows.iter().enumerate() {
        budget::check_rows(cost)?;
        let key: Key = key_cols.iter().map(|&c| c.map(|i| row[i]).unwrap_or(NO_ID)).collect();
        match idx.get(&key) {
            Some(&i) => members[i].push(ri),
            None => {
                idx.insert(key.clone(), order.len());
                order.push(key);
                members.push(vec![ri]);
            }
        }
    }
    Ok((order, members))
}

pub(super) fn group_aggregate(
    graph: &Graph,
    local: &mut LocalVocab,
    b: Bindings,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Bindings, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((rows, aggregates)) = with_verdicts(graph, local, &b, group_vars, aggregates)? {
        drop(b);
        return group_rows(graph, local, rows, group_vars, &aggregates);
    }
    group_rows(graph, local, b, group_vars, aggregates)
}

/// Compute the EXISTS tests in the arguments for all solutions at once.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::type_complexity)]
fn with_verdicts(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Option<(Bindings, Vec<(Variable, AggregateExpression)>)>, String> {
    use AggregateExpression as A;
    // COUNT(DISTINCT *) compares whole solutions.
    if aggregates.iter().any(|(_, a)| matches!(a, A::CountSolutions { distinct: true })) {
        return Ok(None);
    }
    let arguments = aggregates.iter().filter_map(|(_, a)| match a {
        A::FunctionCall { expr, .. } => Some(expr),
        A::CountSolutions { .. } => None,
    });
    let arguments: Vec<&Expression> = arguments.collect();
    let Some(exists_value::Resolved { rows, exprs }) = exists_value::resolve(graph, local, b, &arguments, group_vars)?
    else {
        return Ok(None);
    };
    let mut aggregates = aggregates.to_vec();
    let arguments = aggregates.iter_mut().filter_map(|(_, a)| match a {
        A::FunctionCall { expr, .. } => Some(expr),
        A::CountSolutions { .. } => None,
    });
    for (argument, e) in arguments.zip(exprs) {
        *argument = e;
    }
    Ok(Some((rows, aggregates)))
}

fn group_rows(
    graph: &Graph,
    local: &mut LocalVocab,
    b: Bindings,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Bindings, String> {
    // The opt-in columnar reducer below keeps its own eligibility test.
    #[cfg(not(any(target_arch = "wasm32", feature = "vectorized")))]
    if let Some(rows) = id_groups::try_group_rows(graph, local, &b, group_vars, aggregates)? {
        let vars = group_vars.iter().chain(aggregates.iter().map(|(v, _)| v)).cloned().collect();
        return Ok(Bindings::unsorted(vars, rows));
    }
    group_aggregate_general(graph, local, b, group_vars, aggregates)
}

/// Groups by listing each group's members, then evaluates every aggregate over its list.
pub(super) fn group_aggregate_general(
    graph: &Graph,
    local: &mut LocalVocab,
    b: Bindings,
    group_vars: &[Variable],
    aggregates: &[(Variable, AggregateExpression)],
) -> Result<Bindings, String> {
    // A GROUP BY variable that is never bound anywhere in the WHERE clause has no column in
    // `b`. Per SPARQL 1.1 §11.1 the group key for such a variable evaluates to unbound for every
    // solution, so all rows share the same (unbound) key on that position — they collapse into one
    // group and the variable is unbound in the output. We model the missing column as `None` and
    // feed `NO_ID` (unbound) for it, rather than panicking. (Regression: bead sq-vymy4.)
    let key_cols: Vec<Option<usize>> = group_vars.iter().map(|v| b.col(v)).collect();

    // Group rows by the group-key id tuple, preserving first-seen order (parallel ≥ threshold).
    let (mut order, mut members) = build_groups(&b, &key_cols)?;
    // Whole-dataset aggregate with no GROUP BY: one (empty) group, even if input is empty.
    if group_vars.is_empty() && order.is_empty() {
        order.push(Key::new());
        members.push(Vec::new());
    }

    let mut out_vars: Vec<Variable> = group_vars.to_vec();
    for (v, _) in aggregates {
        out_vars.push(v.clone());
    }

    // (sq-pntvh.4) M4 Phase 4 columnar reducer seam (Seam B): for an eligible
    // aggregate (no DISTINCT, bare-variable argument, all-inline-integer column, supported
    // function), fold each group's ids with a tight integer reducer — no `eval_expr` dispatch
    // per member, no term materialisation, byte-identical output to the scalar path.
    // Declines (→ scalar path below) for anything not provably identical.
    #[cfg(feature = "vectorized")]
    if let Some(rows) = columnar_aggregate(graph, local, &b, group_vars, aggregates, &order, &members, &out_vars) {
        return Ok(Bindings::unsorted(out_vars, rows));
    }

    // Evaluate each group's aggregates (the expensive part — `eval_expr` over every member of
    // every group), then intern the result and build the output row, in first-seen `order`.
    // Interning needs `&mut LocalVocab` and so stays SERIAL and in order, making the ids
    // byte-identical regardless of how evaluation is scheduled.
    let mut rows: Vec<Row> = Vec::with_capacity(order.len());
    let cost = budget::rows_for(group_vars.len());

    // roborev 1429 (Med): bound peak memory. The previous implementation
    // materialised the aggregate `Value`s (and then their resolved ids) for EVERY group at
    // once before building any row — for many-group / large GROUP_CONCAT queries that holds
    // all aggregate output in memory simultaneously. We now process in bounded BATCHES (and,
    // in the sequential path, one group at a time), interning and pushing each batch's rows
    // before evaluating the next, so only a bounded slice of `Value`s is live.
    #[cfg(feature = "parallel")]
    let parallel_eval = b.rows.len() >= PAR_THRESHOLD && !budget::evaluation_capacity_active();
    #[cfg(not(feature = "parallel"))]
    let parallel_eval = false;

    #[cfg(feature = "parallel")]
    if parallel_eval {
        use rayon::prelude::*;
        // Process `members`/`order` in batches of about PAR_THRESHOLD aggregates: evaluate + read-only
        // resolve each batch in parallel, then serially intern only that batch's genuinely
        // new terms and emit its rows. Peak `Value` footprint is one batch, not all groups.
        let batch = (PAR_THRESHOLD / aggregates.len().max(1)).max(1024);
        for (key_chunk, member_chunk) in order.chunks(batch).zip(members.chunks(batch)) {
            let lv: &LocalVocab = local; // immutable reborrow for the read-only parallel phase
            let bref = &b;
            let held = lv.strings.mark();
            let state = WorkerState::capture();
            let resolved = member_chunk
                .par_iter()
                .map_init(|| state.enter(), |_, members| {
                    budget::check_rows(cost)?;
                    aggregates
                        .iter()
                        .map(|(_, agg)| resolve_held(graph, lv, &eval_aggregate(graph, lv, bref, members, agg)?))
                        .collect::<Result<Vec<_>, String>>()
                })
                .collect::<Result<Vec<_>, String>>();
            let resolved: Vec<Vec<Result<Id, Term>>> = state.finish(resolved)?;
            local.strings.reset(held);
            for (key, res) in key_chunk.iter().zip(resolved) {
                let mut row = Row::from_slice(key);
                for r in res {
                    row.push(match r {
                        Ok(id) => id,
                        Err(term) => local.intern(term),
                    });
                }
                rows.push(row);
            }
            local.strings.check_held()?;
        }
    }

    if !parallel_eval {
        // Sequential STREAMING path: eval + intern + push per group, dropping each group's
        // `Value`s before moving to the next, so peak memory is a single group's aggregates.
        for (key, members) in order.iter().zip(&members) {
            budget::check_rows(cost)?;
            let mut row = Row::from_slice(key);
            for (_, agg) in aggregates {
                let v = eval_aggregate(graph, local, &b, members, agg)?;
                let id = value_to_id(graph, local, &v);
                local.strings.check_held()?;
                row.push(id);
            }
            rows.push(row);
        }
    }

    Ok(Bindings::unsorted(out_vars, rows))
}

/// (sq-v411r, survey §B2) Reserved IRI the vendored spargebra parser emits for the
/// zero-arg `MULTIPLICITY()` extension builtin (as a `Function::Custom`, to keep the shared
/// `Function` enum byte-compatible with downstream exhaustive matchers). The engine recognises
/// it in aggregate evaluation and function dispatch; it is never a user-registrable IRI.
pub(crate) const MULTIPLICITY_FN_IRI: &str = "urn:sparq:fn:multiplicity";

// BGP joins retain blank-node and triple-term witnesses, including hidden
// sequence midpoints. Solution mapping identity uses only query variables.
fn solution_columns(b: &Bindings) -> Option<Vec<usize>> {
    let visible = |v: &Variable| !is_witness_variable(v);
    if b.vars.iter().all(visible) {
        return None;
    }
    Some(
        b.vars
            .iter()
            .enumerate()
            .filter_map(|(i, v)| visible(v).then_some(i))
            .collect(),
    )
}

fn solution_key<'a>(row: &'a Row, columns: Option<&[usize]>) -> Cow<'a, Row> {
    match columns {
        Some(columns) => Cow::Owned(columns.iter().map(|&i| row[i]).collect()),
        None => Cow::Borrowed(row),
    }
}

/// (sq-v411r, survey §B2) The DISTINCT solutions of a group paired with each
/// one's bag cardinality (`multiplicity(μ|Ω)`): `(ri, card)` is a representative row index
/// for a distinct solution mapping and how many rows in `members` represent it,
/// in first-seen order. Returns `None` (and does NO work) unless `expr` actually calls
/// `MULTIPLICITY()`, so an aggregate that never references it pays nothing and folds the
/// full bag exactly as before.
///
/// The collapse to distinct members is load-bearing for correctness, NOT an optimisation:
/// the SPARQL algebra's Set Functions are defined over the multiset by iterating its
/// DISTINCT elements weighted by `multiplicity`, so `SUM(?x * MULTIPLICITY())` must visit
/// `?x=10` once (with multiplicity 3), not three times — otherwise a value occurring `k`
/// times would contribute `k²·x` instead of `k·x`. With this collapse the standard identity
/// `SUM(?x * MULTIPLICITY()) == SUM(?x)` (over the bag) holds. Solution identity uses all
/// query variables, matching `COUNT(DISTINCT *)`. BGP matching is bag semantics, so duplicate
/// solutions are preserved as repeated rows up to this point.
pub(super) fn group_multiplicities(b: &Bindings, members: &[usize], expr: &Expression) -> Option<Vec<(usize, u64)>> {
    if !expr_uses_multiplicity(expr) {
        return None;
    }
    let columns = solution_columns(b);
    let mut indices = FxHashMap::default();
    let mut counts: Vec<(usize, u64)> = Vec::new();
    for &ri in members {
        if budget::stop_after(1) {
            break;
        }
        let index = indices
            .entry(solution_key(&b.rows[ri], columns.as_deref()))
            .or_insert(counts.len());
        if *index == counts.len() {
            counts.push((ri, 0));
        }
        counts[*index].1 += 1;
    }
    Some(counts)
}

/// Whether `expr` contains a `MULTIPLICITY()` call anywhere in its tree. An `Exists`
/// sub-pattern is NOT descended into: a `MULTIPLICITY()` there belongs to that
/// (un-aggregated) sub-query's scope, not this aggregate's member — and would
/// correctly evaluate against the thread-local's restored (absent) context.
pub(super) fn expr_uses_multiplicity(expr: &Expression) -> bool {
    use Expression as E;
    match expr {
        // `MULTIPLICITY()` is parsed as a `Function::Custom` with the reserved IRI
        // (see `MULTIPLICITY_FN_IRI`) so the shared `Function` enum stays byte-compatible
        // with downstream exhaustive matchers (sparopt/spareval).
        E::FunctionCall(spargebra::algebra::Function::Custom(nn), args)
            if args.is_empty() && nn.as_str() == MULTIPLICITY_FN_IRI =>
        {
            true
        }
        E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) | E::Exists(_) => false,
        E::Or(a, c)
        | E::And(a, c)
        | E::Equal(a, c)
        | E::SameTerm(a, c)
        | E::Greater(a, c)
        | E::GreaterOrEqual(a, c)
        | E::Less(a, c)
        | E::LessOrEqual(a, c)
        | E::Add(a, c)
        | E::Subtract(a, c)
        | E::Multiply(a, c)
        | E::Divide(a, c) => expr_uses_multiplicity(a) || expr_uses_multiplicity(c),
        E::UnaryPlus(a) | E::UnaryMinus(a) | E::Not(a) => expr_uses_multiplicity(a),
        E::If(a, c, d) => {
            expr_uses_multiplicity(a) || expr_uses_multiplicity(c) || expr_uses_multiplicity(d)
        }
        E::In(a, list) => expr_uses_multiplicity(a) || list.iter().any(expr_uses_multiplicity),
        E::Coalesce(list) | E::FunctionCall(_, list) => list.iter().any(expr_uses_multiplicity),
    }
}

pub(super) fn eval_aggregate(graph: &Graph, local: &LocalVocab, b: &Bindings, members: &[usize], agg: &AggregateExpression) -> Result<Value, String> {
    match agg {
        AggregateExpression::CountSolutions { distinct } => {
            let n = if *distinct {
                let columns = solution_columns(b);
                let mut seen = WorkSet::new();
                members
                    .iter()
                    .filter(|&&ri| !budget::stop_after(1) && seen.insert(solution_key(&b.rows[ri], columns.as_deref())))
                    .count()
            } else {
                members.len()
            };
            Ok(Value::Num(Num::Int(n as i64)))
        }
        AggregateExpression::FunctionCall { name, expr, distinct } => {
            // MIN/MAX over an all-temporal column: borrow exact lexical keys by ID.
            // No term is materialised; parsing is linear in the literal length.
            // Fall through to the general path on any non-temporal member.
            if let AggregateFunction::Min | AggregateFunction::Max = name {
                let is_min = matches!(name, AggregateFunction::Min);
                if let Some(v) = minmax_temporal(graph, local, b, members, expr, *distinct, is_min) {
                    return Ok(v);
                }
            }
            // (sq-5qz9) A declared custom aggregate IRI: fold the group's
            // per-member values through the installed registry. Unlike the builtins,
            // the user aggregate sees the FULL member sequence (an unbound member is
            // passed as `None`, not skipped) so it can implement count-style or
            // unbound-sensitive aggregates; DISTINCT de-duplicates the materialised
            // member terms first (treating two unbound members as equal). The closure
            // works in `oxrdf::Term`, so the per-member value is materialised to a term.
            #[cfg(feature = "window-functions")]
            if let AggregateFunction::Custom(iri) = name {
                return eval_custom_aggregate(graph, local, b, members, expr, *distinct, iri.as_str());
            }
            // Collect the per-member values of `expr`. An UNBOUND member (a variable
            // with no binding in that row, e.g. an OPTIONAL one) is SKIPPED for every aggregate,
            // matching SPARQL "aggregate over the bound values": SUM/AVG over an OPTIONAL column
            // must still sum the rows that do have a value, not collapse to unbound. Only a
            // genuine expression ERROR (`Value::Error`, e.g. a type error inside `expr`) is fatal
            // for SUM/AVG/GROUP_CONCAT. A BOUND but non-numeric member is pushed into `vals` and turns SUM/AVG
            // into a type error downstream (`as_numeric` -> None), per agg-err-01.
            let mut vals: Vec<Value> = Vec::with_capacity(members.len());
            let mut errored = false;
            // Stop collecting before the kept members, or the GROUP_CONCAT result they
            // make up, outgrow the bounds on computed strings.
            let held = local.strings.scoped();
            let column = match expr {
                Expression::Variable(v) => Some(b.col(v)),
                _ => None,
            };
            let separator = match name {
                AggregateFunction::GroupConcat { separator } => Some(separator.as_deref().unwrap_or(" ")),
                _ => None,
            };
            let mut concat_len: Option<usize> = None;
            // GROUP_CONCAT has no answer once one member has failed or has no string form, so
            // no text needs to fit then.
            let mut no_form = false;
            // DISTINCT compares RDF terms, including datatype and original spelling. A computed
            // number or Boolean can denote the very same term as a scan. A repeated term is
            // found among the kept ones, so no copy of them is held.
            let mut terms = Positions::default();
            let mut keep = |vals: &mut Vec<Value>, ri: usize, v: Value, errored: bool| -> Result<(), String> {
                if *distinct {
                    let short;
                    let term = match &v {
                        Value::Term(t) => Some(t),
                        _ => {
                            short = value_as_term(&v);
                            short.as_ref()
                        }
                    };
                    let new = terms.insert(FxBuildHasher.hash_one(term), |i| match &vals[i] {
                        Value::Term(kept) => Some(kept) == term,
                        kept => value_as_term(kept).as_ref() == term,
                    });
                    if !new {
                        return Ok(());
                    }
                }
                if let Some(separator) = separator.filter(|_| !errored && !no_form) {
                    match value_text(&v).filter(|_| !matches!(v, Value::Term(Term::BlankNode(_)))) {
                        Some(piece) => {
                            let len = concat_len.map_or(0, |n| n.saturating_add(separator.len()));
                            let len = len.saturating_add(piece.len());
                            local.strings.check_len(len)?;
                            concat_len = Some(len);
                        }
                        None => no_form = true,
                    }
                }
                match column {
                    Some(column) => held.add_id(column.map_or(NO_ID, |c| b.rows[ri][c]))?,
                    None => held.add_value(&v)?,
                }
                vals.push(v);
                Ok(())
            };
            // (sq-v411r, §B2) Only build the multiplicity table when the argument
            // actually calls `MULTIPLICITY()` — the overwhelmingly common aggregate pays
            // nothing (no table, no thread-local write) and folds the full bag below. When
            // present, fold the DISTINCT solutions instead, each weighted by its bag
            // cardinality via the thread-local, per the Set-Function algebra (see
            // `group_multiplicities`).
            let cost = budget::rows_for_expressions([expr]);
            match group_multiplicities(b, members, expr) {
                None => {
                    for &ri in members {
                        budget::check_rows(cost)?;
                        let _row = RowIndex::enter(ri);
                        let v = eval_expr(graph, local, b, &b.rows[ri], expr)?;
                        match v {
                            Value::Unbound => {}             // skip: aggregate ignores unbound rows
                            Value::Error => errored = true,
                            _ => keep(&mut vals, ri, v, errored)?,
                        }
                    }
                }
                Some(distinct) => {
                    for (ri, card) in distinct {
                        budget::check_rows(cost)?;
                        let _mg = multiplicity::set(card);
                        let _row = RowIndex::enter(ri);
                        let v = eval_expr(graph, local, b, &b.rows[ri], expr)?;
                        match v {
                            Value::Unbound => {}
                            Value::Error => errored = true,
                            _ => keep(&mut vals, ri, v, errored)?,
                        }
                    }
                }
            }
            match name {
                AggregateFunction::Count => Ok(Value::Num(Num::Int(vals.len() as i64))),
                // SUM/AVG with operand-type promotion: int+int stays integer, decimals
                // stay decimal (exact), floats/doubles promote. Any non-numeric or
                // errored member invalidates the sum. AVG returns integer zero
                // when COUNT is zero, before inspecting the sum (SPARQL 18.5.1.4).
                AggregateFunction::Sum => Ok(sum_values(&vals, errored).map(num_canonical_term).unwrap_or(Value::Error)),
                AggregateFunction::Avg => {
                    if vals.is_empty() {
                        return Ok(Value::Num(Num::Int(0))); // AVG({}) = 0 per SPARQL
                    }
                    Ok(sum_values(&vals, errored)
                        .and_then(|s| numeric_capacity::binop(s, Num::Int(vals.len() as i64), ArithOp::Div))
                        .map(Value::Num)
                        .unwrap_or(Value::Error))
                }
                // MIN/MAX select an input RDF term. Numeric comparisons
                // must not replace its lexical form or datatype with a new term.
                AggregateFunction::Min => Ok(minmax_values(vals, Ordering::Less)),
                AggregateFunction::Max => Ok(minmax_values(vals, Ordering::Greater)),
                AggregateFunction::GroupConcat { .. } => {
                    if errored || no_form {
                        return Ok(Value::Error);
                    }
                    let mut joined = String::with_capacity(concat_len.unwrap_or(0));
                    for (i, piece) in vals.iter().filter_map(value_text).enumerate() {
                        if budget::stop_after(1) {
                            break;
                        }
                        if i > 0 {
                            joined.push_str(separator.unwrap_or(" "));
                        }
                        joined.push_str(&piece);
                    }
                    Ok(Value::Term(Term::Literal(Literal::new_simple_literal(joined))))
                }
                AggregateFunction::Sample => Ok(vals.into_iter().next().unwrap_or(Value::Unbound)),
                _ => Err("M2: unsupported aggregate".into()),
            }
        }
    }
}

/// (sq-5qz9) Evaluate a declared custom aggregate IRI against the
/// installed [`crate::CustomAggregateRegistry`]. Materialises each group member's
/// value of `expr` to an `Option<Term>` (`None` ≡ unbound for that member —
/// passed THROUGH, not skipped, so a user count-style aggregate can see it),
/// applies DISTINCT over the materialised members, then folds via the closure.
/// A missing registry / unregistered IRI is the same hard error the registry-free
/// path raises; a closure `Err` is a SPARQL expression error (→ unbound result).
#[cfg(feature = "window-functions")]
pub(super) fn eval_custom_aggregate(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    members: &[usize],
    expr: &Expression,
    distinct: bool,
    iri: &str,
) -> Result<Value, String> {
    let Some(f) = aggregates::lookup(iri) else {
        return Err(format!("unsupported SPARQL function: no custom aggregate registered for <{iri}>"));
    };
    let mut args: Vec<Option<Term>> = Vec::with_capacity(members.len());
    let held = local.strings.scoped();
    // (sq-v411r) `MULTIPLICITY()` works inside a custom aggregate's argument too:
    // when it appears, fold the DISTINCT solutions weighted by each one's bag cardinality
    // (same algebra as the builtins); otherwise fold the full bag exactly as before.
    let mults = group_multiplicities(b, members, expr);
    let iter: Vec<(usize, Option<u64>)> = match &mults {
        None => members.iter().map(|&ri| (ri, None)).collect(),
        Some(distinct) => distinct.iter().map(|&(ri, card)| (ri, Some(card))).collect(),
    };
    let cost = budget::rows_for_expressions([expr]);
    for (ri, card) in iter {
        budget::check_rows(cost)?;
        let _mg = card.map(multiplicity::set);
        let _row = RowIndex::enter(ri);
        let v = eval_expr(graph, local, b, &b.rows[ri], expr)?;
        // A genuine expression error inside the argument makes the aggregate a
        // SPARQL error (→ unbound), mirroring SUM/AVG; an unbound member is a
        // first-class `None` argument the user aggregate decides how to treat.
        if matches!(v, Value::Error) {
            return Ok(Value::Error);
        }
        match expr {
            Expression::Variable(v) => held.add_id(b.col(v).map_or(NO_ID, |c| b.rows[ri][c]))?,
            _ => held.add_value(&v)?,
        }
        args.push(value_as_term(&v));
    }
    if distinct {
        let mut seen = FxHashSet::default();
        let mut new = args
            .iter()
            .map(|t| !budget::stop_after(1) && seen.insert(t.as_ref()))
            .collect::<Vec<_>>()
            .into_iter();
        args.retain(|_| new.next() == Some(true));
    }
    match f(&args) {
        Ok(Some(t)) => {
            local.strings.check_len(computed_strings::term_bytes(&t))?;
            Ok(Value::Term(t))
        }
        Ok(None) => Ok(Value::Unbound),
        Err(_) => Ok(Value::Error), // expression error → unbound aggregate (builtin discipline)
    }
}

/// Typed SUM with XPath promotion; `None` (a type error) if any member was non-numeric
/// or errored. The empty sum is `"0"^^xsd:integer`.
pub(super) fn sum_values(vals: &[Value], errored: bool) -> Option<Num> {
    if errored {
        return None;
    }
    let mut acc = Num::Int(0);
    for v in vals {
        if budget::stop_after(1) {
            return None;
        }
        acc = numeric_capacity::binop(acc, as_numeric(v)?, ArithOp::Add)?;
    }
    Some(acc)
}

/// The order MIN and MAX give two members, each with its exact number if it has one.
///
/// It is the order of ORDER BY: `compare_values(..).unwrap_or(Equal)`. Two in-tower
/// int/decimal members with a decidable, unequal exact order are settled by that order
/// first, which `compare_values` refines but never contradicts; every other pair (a tie, a
/// float, a scale overflow, a strict-capacity pair) goes to it.
pub(super) fn minmax_order(x: &Value, exact_x: Option<Dec>, y: &Value, exact_y: Option<Dec>) -> Ordering {
    let exact = exact_x.zip(exact_y).and_then(|(x, y)| x.cmp(y));
    exact
        .filter(|o| *o != Ordering::Equal)
        .unwrap_or_else(|| compare_values(x, y).unwrap_or(Ordering::Equal))
}

/// MIN/MAX: an all-numeric group compares by VALUE (exact for int/decimal) and returns
/// the selected original operand; any non-numeric member uses the total-order term
/// comparison (which must order across types for the SPARQL MIN/MAX-over-anything case).
pub(super) fn minmax_values(mut vals: Vec<Value>, keep: Ordering) -> Value {
    if vals.is_empty() {
        return Value::Unbound;
    }
    if budget::canonical_answers() {
        if budget::strict_numeric() {
            for v in &vals {
                let _ = as_numeric(v);
            }
        }
        let terms = vals.into_iter().filter_map(canonical_sort_term);
        let result = if keep == Ordering::Less {
            terms.min_by(crate::canonical::minmax_order)
        } else {
            terms.max_by(crate::canonical::minmax_order)
        };
        return result.map_or(Value::Unbound, Value::Term);
    }
    // MIN keeps the FIRST of equal members and MAX the LAST (`Iterator::min_by`/`max_by`).
    // Reading each member as a number also records a strict-budget capacity failure.
    let nums: Vec<Option<Num>> =
        vals.iter().map(|v| if budget::stop_after(1) { None } else { as_numeric(v) }).collect();
    let decs: Vec<_> = if budget::strict_numeric() {
        Vec::new()
    } else {
        nums.iter().map(|n| n.and_then(Num::to_dec)).collect()
    };
    let exact = |i: usize| decs.get(i).copied().flatten();
    let mut best = 0;
    for i in 1..vals.len() {
        if budget::stop_after(1) {
            break;
        }
        let o = minmax_order(&vals[i], exact(i), &vals[best], exact(best));
        if if keep == Ordering::Less { o == Ordering::Less } else { o != Ordering::Less } {
            best = i;
        }
    }
    vals.swap_remove(best)
}

/// MIN/MAX over a variable whose group members are ALL well-formed temporal
/// (dateTime/date) graph terms, folded through exact borrowed lexical keys.
/// `None` falls back to the general (materialise + compare_values) path: any unbound
/// member is skipped (as the general path skips it), but a local-vocab or
/// non-temporal member aborts the fast path entirely.
///
/// Tie semantics replicate `minmax_values` exactly: the comparator is
/// `compare_values(..).unwrap_or(Equal)` — which for two temporals IS
/// `ExactTemporal::compare_total` (kind-first, then the timeline order extended over the
/// indeterminate mixed-timezone window) — with MIN keeping the FIRST of
/// equal members (`Iterator::min_by`) and MAX the LAST (`Iterator::max_by`); DISTINCT
/// drops later duplicate terms first (same term ⇔ same id for graph terms), which can
/// change which of two equal-VALUED but distinct terms MAX returns, exactly as the
/// general path does.
pub(super) fn minmax_temporal(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    members: &[usize],
    expr: &Expression,
    distinct: bool,
    is_min: bool,
) -> Option<Value> {
    if budget::canonical_answers() {
        return None;
    }
    let Expression::Variable(v) = expr else { return None };
    let col = b.col(v)?;
    let mut seen: FxHashSet<Id> = FxHashSet::default();
    let mut best: Option<(ExactTemporal<'_>, Id)> = None;
    for &ri in members {
        if budget::stop_after(1) {
            return None; // the general path stops too
        }
        let id = b.rows[ri][col];
        if id == NO_ID {
            continue; // unbound member: MIN/MAX skips it
        }
        if is_local(id) {
            return None; // computed term: general path
        }
        let t = temporal_of_id(graph, id)?; // non-temporal/ill-formed: general path
        if distinct && !seen.insert(id) {
            continue;
        }
        best = Some(match best {
            None => (t, id),
            Some((bt, bid)) => {
                // sq-wjl8i KIND-FIRST + sq-2k5py, both now in the
                // shared `ExactTemporal::compare_total`, so this fold cannot drift from
                // `compare_values`: a cross-kind (dateTime vs date) pair ranks by
                // `LiteralKind` (DateTime < Date), never lexically, and within a kind the
                // timeline order is TOTAL (instant, then timezone presence) — the former
                // lexical fallback for the indeterminate window was intransitive.
                let ord = ExactTemporal::compare_total(t, bt);
                let replace = if is_min { ord == Ordering::Less } else { ord != Ordering::Less };
                if replace {
                    (t, id)
                } else {
                    (bt, bid)
                }
            }
        });
    }
    Some(match best {
        Some((_, id)) => Value::Term(term_of(graph, local, id).expect("aggregate member id resolves")),
        None => Value::Unbound, // no bound members
    })
}

/// Value comparison of two typed numerics: exact when both are int/decimal, f64 otherwise.
///
/// XPath `op:numeric-*` promotion via [`Num::cmp_relational`]: an `xs:float` against an
/// integer/decimal compares in the FLOAT tier (`"0.1"^^xsd:float = 0.1` is true), not as two
/// `f64`s.
pub(super) fn num_compare(a: Num, c: Num) -> Option<Ordering> {
    if budget::strict_numeric() {
        return numeric_capacity::comparable(a, c).then(|| a.cmp_relational(c)).flatten();
    }
    a.cmp_relational(c)
}

/// Whether two DISTINCT cached `f64` operand values could still compare EQUAL under XPath
/// promotion to `xs:float`. The numeric caches are untyped, but `"0.1"^^xsd:float` caches its
/// `f32` value (0.100000001490116…) while `0.1` caches 0.1: unequal as `f64`, equal once the
/// decimal is promoted to float. `f32` rounding is monotonic, so promotion can only turn an
/// `f64` inequality into a tie, never flip an order — and only when both values round to the
/// same `f32`. A cached decimal's `f64` may sit one rounding away from its exact value, so
/// adjacent `f32`s count too. The fast paths decide every other unequal pair by `f64` and send
/// this rare one to the typed evaluator.
#[inline]
pub(super) fn f32_promotion_may_tie(x: f64, y: f64) -> bool {
    #[inline]
    fn key(f: f32) -> i64 {
        let b = f.to_bits() as i32;
        i64::from(if b < 0 { -(b & i32::MAX) } else { b })
    }
    if x.is_nan() || y.is_nan() {
        return false;
    }
    let (a, b) = (x as f32, y as f32);
    a == b || key(a).abs_diff(key(b)) <= 1
}

#[cfg(test)]
pub(super) fn value_key(v: &Value) -> String {
    match v {
        Value::Term(t) => format!("T{t}"),
        Value::Num(n) => format!("N{}^^{}", numeric_lexical(*n), n.datatype().as_str()),
        Value::Bool(b) => format!("B{b}"),
        Value::Unbound => "U".to_string(),
        Value::Error => "E".to_string(),
    }
}
