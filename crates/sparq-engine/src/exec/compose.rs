use super::*;

// ---- OPTIONAL / UNION / MINUS / VALUES / BIND --------------------------------

/// A following !BOUND can make every matched solution disposable. Keep
/// both operator budget checks and feed the survivors to the usual filter.
pub(super) fn eval_filter_input(
    graph: &Graph,
    local: &mut LocalVocab,
    inner: &GraphPattern,
    _filter: &Expression,
) -> Result<Bindings, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let GraphPattern::LeftJoin {
        left,
        right,
        expression,
    } = inner
    {
        if let Some(witness) = unmatched_witness(local, _filter) {
            return eval_operator(graph, inner, &[], || {
                budget::check(0)?;
                eval_optional(
                    graph,
                    local,
                    left,
                    right,
                    expression.as_ref(),
                    Some(&witness),
                )
            });
        }
    }
    eval_graph_pattern(graph, local, inner)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn unmatched_witness(local: &LocalVocab, filter: &Expression) -> Option<Variable> {
    let witness = as_not_bound_var(filter)?;
    // Captured bindings override columns. Capacity checks and traces must
    // see the entire intermediate, including solutions the filter removes.
    if !local.correlation.is_empty()
        || local.substitute_exists_domains
        || budget::evaluation_capacity_active()
        || trace::enabled()
    {
        return None;
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return None;
    }
    if budget::keep_ordinary_plan() {
        return None;
    }
    Some(witness)
}

pub(super) fn eval_optional(
    graph: &Graph,
    local: &mut LocalVocab,
    left: &GraphPattern,
    right: &GraphPattern,
    expr: Option<&Expression>,
    witness: Option<&Variable>,
) -> Result<Bindings, String> {
    let l = eval_graph_pattern(graph, local, left)?;
    eval_optional_from(graph, local, l, right, expr, witness)
}

/// [`eval_optional`] with the left side already evaluated.
pub(super) fn eval_optional_from(
    graph: &Graph,
    local: &mut LocalVocab,
    l: Bindings,
    right: &GraphPattern,
    expr: Option<&Expression>,
    witness: Option<&Variable>,
) -> Result<Bindings, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let (Some(w), Some(condition)) = (witness, expr) {
        return eval_conditional_unmatched(graph, local, l, right, condition, w);
    }
    let r = optional_right(graph, local, &l, right)?;
    left_outer_join_impl(graph, local, l, r, expr, usize::MAX, witness)
}

// Keep the nested join's temporaries out of each recursive OPTIONAL frame.
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
fn eval_conditional_unmatched(
    graph: &Graph,
    local: &mut LocalVocab,
    l: Bindings,
    right: &GraphPattern,
    condition: &Expression,
    witness: &Variable,
) -> Result<Bindings, String> {
    // The outer condition can exclude exactly the inner OPTIONAL matches.
    // A following !BOUND on the witness then needs only the surviving keys.
    if let GraphPattern::LeftJoin {
        left: middle,
        right: tail,
        expression: None,
    } = right
    {
        if let Some(flag) = as_not_bound_var(condition) {
            budget::check(0)?;
            let m = eval_graph_pattern(graph, local, middle)?;
            let t = optional_right(graph, local, &m, tail)?;
            if let Some((lk, vars, keys)) = nested_unmatched_keys(&l, &m, &t.bindings, witness, &flag) {
                drop((m, t));
                budget::check(0)?;
                // Use the same left sort as the merge, including its tie order.
                let mut rows = l.rows;
                sort_rows(&mut rows, lk);
                rows.retain(|row| !keys.contains(row[lk]));
                for (i, row) in rows.iter_mut().enumerate() {
                    if i.is_multiple_of(1024) {
                        budget::check_with_width(i, vars.len())?;
                    }
                    row.resize(vars.len(), NO_ID);
                }
                return Ok(Bindings::new(vars, rows, Some(l.vars[lk].clone())));
            }
            // Both operands are intact on decline. Run the usual joins once.
            let r = eval_operator(graph, right, &[], || {
                left_outer_join_impl(graph, local, m, t, None, usize::MAX, None)
            })?;
            return left_outer_join_impl(
                graph, local, l, r.into(), Some(condition), usize::MAX, Some(witness),
            );
        }
    }
    let r = optional_right(graph, local, &l, right)?;
    left_outer_join_impl(graph, local, l, r, Some(condition), usize::MAX, Some(witness))
}

/// The right relation and, for a dispatched SERVICE, the left column that
/// selected its endpoint. UNDEF is a wildcard for ordinary join keys, but
/// it cannot select an endpoint or borrow another solution's response.
pub(super) struct JoinOperand {
    pub(super) bindings: Bindings,
    pub(super) endpoint: Option<usize>,
}

impl From<Bindings> for JoinOperand {
    fn from(bindings: Bindings) -> Self {
        Self { bindings, endpoint: None }
    }
}

#[cfg(feature = "service")]
impl JoinOperand {
    pub(super) fn reattach(self, mut left: Bindings) -> Bindings {
        if let Some(col) = self.endpoint {
            left.retain_rows(|row| row[col] != NO_ID);
        }
        join_bindings(left, self.bindings)
    }
}

fn optional_right(
    graph: &Graph,
    local: &mut LocalVocab,
    _left: &Bindings,
    right: &GraphPattern,
) -> Result<JoinOperand, String> {
    // SERVICE pushdown restricts the remote relation. Reattach the same
    // left input once, including all rows with no remote match.
    #[cfg(feature = "service")]
    if let Some(r) = try_bound_join_service(graph, local, _left, right)? {
        return Ok(r);
    }
    eval_operand(graph, local, right, _left).map(Into::into)
}

/// The solutions of `p` that can be compatible with a row of `_known`, and
/// possibly others.
pub(super) fn eval_operand(
    graph: &Graph,
    local: &mut LocalVocab,
    p: &GraphPattern,
    _known: &Bindings,
) -> Result<Bindings, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(b) = restrict::operand(graph, local, p, _known)? {
        return Ok(b);
    }
    eval_graph_pattern(graph, local, p)
}

/// In L OPTIONAL (M OPTIONAL T), a bound T-only flag excludes every
/// matched M row. An L row survives iff its key is absent from the M
/// rows whose witness is missing from T. Both joins must be fully bound
/// single-key merges and neither tested variable may come from L.
#[cfg(not(target_arch = "wasm32"))]
fn nested_unmatched_keys(
    left: &Bindings,
    middle: &Bindings,
    tail: &Bindings,
    witness: &Variable,
    flag: &Variable,
) -> Option<(usize, Vec<Variable>, crate::semijoin::KeyFilter)> {
    use crate::semijoin::KeyFilter;

    // Only replace two spilled inputs. Keep narrow merges on their usual path.
    let inline = Row::new().inline_size();
    if middle.vars.len() <= inline
        || tail.vars.len() <= inline
        || left.rows.len() > middle.rows.len()
        || tail.rows.len() > middle.rows.len()
        || tail.vars.iter().any(|v| left.col(v).is_some())
        || middle.col(flag).is_some()
    {
        return None;
    }
    let mw = middle.col(witness)?;
    let tw = tail.col(witness)?;
    let (mut vars, outer, _) = join_layout(left, middle);
    let &[(lk, mk)] = outer.as_slice() else {
        return None;
    };
    let (_, inner, append) = join_layout(middle, tail);
    if inner != [(mw, tw)]
        || left
            .rows
            .iter()
            .any(|r| r.len() != left.vars.len() || r[lk] == NO_ID)
    {
        return None;
    }

    let bounds = |input: &Bindings, key: usize, required: usize| {
        let (mut lo, mut hi) = (Id::MAX, NO_ID);
        for row in &input.rows {
            if row.len() != input.vars.len() || row[required] == NO_ID {
                return None;
            }
            lo = lo.min(row[key]);
            hi = hi.max(row[key]);
        }
        (lo != NO_ID && lo <= hi).then_some((lo, hi))
    };
    let (tmin, tmax) = bounds(tail, tw, tail.col(flag)?)?;
    let (mmin, mmax) = bounds(middle, mk, mw)?;
    // Each bitmap costs at most one word per input row. Membership stays
    // linear even for alternating witnesses or already sorted inputs.
    let witnesses = KeyFilter::bounded_bitmap(
        tmin,
        tmax,
        tail.rows.iter().map(|row| row[tw]),
        tail.rows.len() as u64 * u64::BITS as u64,
    )?;
    let keys = KeyFilter::bounded_bitmap(
        mmin,
        mmax,
        middle
            .rows
            .iter()
            .filter(|row| !witnesses.contains(row[mw]))
            .map(|row| row[mk]),
        middle.rows.len() as u64 * u64::BITS as u64,
    )?;
    vars.extend(append.into_iter().map(|i| tail.vars[i].clone()));
    Some((lk, vars, keys))
}

/// Once the witness is known to be bound on every right row and absent
/// from the left, only unmatched left rows can pass. A condition on a
/// right-only binding can be checked once per right row before the merge.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_unmatched_merge(
    left: &Bindings,
    right: &mut Bindings,
    witness: &Variable,
    expr: Option<&Expression>,
) -> bool {
    let right_only = |v| right.col(v).filter(|_| left.col(v).is_none());
    let Some(col) = right_only(witness) else {
        return false;
    };
    // The witness must land at its declared column after appending right-only values.
    if left.rows.iter().any(|row| row.len() != left.vars.len())
        || right
            .rows
            .iter()
            .any(|row| row.len() != right.vars.len() || row[col] == NO_ID)
    {
        return false;
    }
    if let Some(expr) = expr {
        let (var, bound) = match expr {
            Expression::Bound(v) => (v, true),
            Expression::Not(inner) => match inner.as_ref() {
                Expression::Bound(v) => (v, false),
                _ => return false,
            },
            _ => return false,
        };
        let Some(c) = right_only(var) else {
            return false;
        };
        right.rows.retain(|row| (row[c] != NO_ID) == bound);
    }
    true
}

pub(super) fn left_outer_join(graph: &Graph, local: &mut LocalVocab, left: Bindings, right: Bindings, expr: Option<&Expression>) -> Result<Bindings, String> {
    left_outer_join_capped(graph, local, left, right, expr, usize::MAX)
}

pub(super) fn left_outer_join_capped(
    graph: &Graph,
    local: &LocalVocab,
    left: Bindings,
    right: Bindings,
    expr: Option<&Expression>,
    cap: usize,
) -> Result<Bindings, String> {
    left_outer_join_impl(graph, local, left, right.into(), expr, cap, None)
}

fn left_outer_join_impl(
    graph: &Graph,
    local: &LocalVocab,
    left: Bindings,
    JoinOperand { bindings: right, endpoint }: JoinOperand,
    expr: Option<&Expression>,
    cap: usize,
    _witness: Option<&Variable>,
) -> Result<Bindings, String> {
    let (out_vars, shared, right_only) = join_layout(&left, &right);
    let mut join = LeftJoin {
        graph,
        local,
        expr,
        shared: &shared,
        right_only: &right_only,
        cap,
        rejected: 0,
        cost: budget::rows_for_expressions(expr),
        output: Bindings::unsorted(out_vars, Vec::new()),
    };
    if cap == 0 {
        return Ok(join.output);
    }

    // Sort-merge left outer join for the common case — exactly one shared variable,
    // fully bound on both sides (the typical `?s p ?o OPTIONAL { ?s q ?r }`). It
    // avoids building a hash table over the entire right side (which dominates on
    // large OPTIONALs); QLever uses the same sorted-merge strategy here.
    if shared.len() == 1 {
        let (lk, rk) = shared[0];
        if !any_unbound(&left.rows, &[lk]) && !any_unbound(&right.rows, &[rk]) {
            #[cfg(not(target_arch = "wasm32"))]
            let mut right = right;
            #[cfg(not(target_arch = "wasm32"))]
            let unmatched_only =
                _witness.is_some_and(|v| prepare_unmatched_merge(&left, &mut right, v, expr));
            #[cfg(target_arch = "wasm32")]
            let unmatched_only = false;
            let mut out = left_outer_merge(left, right, lk, rk, join, unmatched_only)?;
            out.sorted_by = out.vars.get(lk).cloned();
            return Ok(out);
        }
    }

    // Hash the right side by its shared-variable key when those columns are fully
    // bound; otherwise fall back to a compatibility scan (shared vars may be
    // unbound, in which case they act as wildcards).
    let lcols: Vec<usize> = shared.iter().map(|&(lc, _)| lc).collect();
    let rcols: Vec<usize> = shared.iter().map(|&(_, rc)| rc).collect();
    let table: Option<FxHashMap<Key, Posting>> =
        if !shared.is_empty() && !any_unbound(&left.rows, &lcols) && !any_unbound(&right.rows, &rcols) {
            let mut t: FxHashMap<Key, Posting> = FxHashMap::default();
            for (ri, row) in right.rows.iter().enumerate() {
                t.entry(rcols.iter().map(|&c| row[c]).collect()).or_default().push(ri);
            }
            Some(t)
        } else {
            None
        };

    // The rows of the right side for a row of the left side, if either has unbound cells.
    let mut keys = partial_keys::PartialKeys::new(&right.rows, shared.iter().map(|&(lc, rc)| (rc, lc)).collect());
    let mut found = Vec::new();
    for lrow in &left.rows {
        // Coarse budget check once per left row.
        if budget::exhausted(join.output.rows.len()) {
            break;
        }
        // A dispatched endpoint is shared, so an unbound endpoint always
        // reaches this path. Preserve its left row exactly once for OPTIONAL.
        let list = if endpoint.is_some_and(|col| lrow[col] == NO_ID) {
            Some(&[][..])
        } else if let Some(t) = &table {
            let key: Key = lcols.iter().map(|&c| lrow[c]).collect();
            Some(t.get(&key).map_or(&[][..], |matches| matches))
        } else {
            keys.find(lrow, &mut found).then_some(&found[..])
        };
        if join.emit(lrow, keys.matches(lrow, list).map(|ri| &right.rows[ri]))? {
            break;
        }
    }
    Ok(join.output)
}

struct LeftJoin<'a> {
    graph: &'a Graph,
    local: &'a LocalVocab<'a>,
    expr: Option<&'a Expression>,
    shared: &'a [(usize, usize)],
    right_only: &'a [usize],
    cap: usize,
    rejected: u64,
    /// The rows that one candidate counts as.
    cost: usize,
    output: Bindings,
}

impl LeftJoin<'_> {
    /// Rejections reuse the next output slot. Once BNODE(str) has been
    /// evaluated, give each attempt its own identity in that slot.
    fn prepare_candidate(&mut self) -> usize {
        let i = self.output.rows.len();
        if let Some(scope) = self.output.bnode_scope.get_mut() {
            scope.set_row(i, i as u64 + self.rejected);
        }
        i
    }

    fn emit_unmatched(&mut self, mut row: Row) {
        row.extend(std::iter::repeat_n(NO_ID, self.right_only.len()));
        self.prepare_candidate();
        self.output.rows.push(row);
    }

    /// Emit solutions for one left row, stopping only on a full output.
    /// An unmatched row requires exhausting every compatible candidate.
    fn emit<'r>(
        &mut self,
        lrow: &Row,
        candidates: impl Iterator<Item = &'r Row>,
    ) -> Result<bool, String> {
        let before = self.output.rows.len();
        for rrow in candidates {
            budget::check_rows(self.cost)?;
            #[cfg(all(test, not(target_arch = "wasm32")))]
            {
                use unmatched_tests::COMBINED;
                COMBINED.set(COMBINED.get() + 1);
            }
            let combined = merge_rows(lrow, rrow, self.shared, self.right_only);
            if let Some(expr) = self.expr {
                // Even rejected candidates can expose BNODE(str) to callbacks.
                let _row = RowIndex::enter(self.prepare_candidate());
                let value = eval_expr(self.graph, self.local, &self.output, &combined, expr)?;
                if !effective_boolean(&value, self.local.ebv_semantics) {
                    self.rejected += 1;
                    continue;
                }
            }
            self.output.rows.push(combined);
            let rows = self.output.rows.len();
            if rows == self.cap {
                return Ok(true);
            }
            if rows.is_multiple_of(sjoin::GROUP_POLL) {
                budget::check_with_width(rows, self.output.vars.len())?;
            }
        }
        if self.output.rows.len() == before {
            self.emit_unmatched(lrow.clone());
        }
        Ok(self.output.rows.len() == self.cap)
    }
}

/// Sort-merge left outer join on a single shared variable (`lk`/`rk` columns).
fn left_outer_merge(
    mut left: Bindings,
    mut right: Bindings,
    lk: usize,
    rk: usize,
    mut join: LeftJoin<'_>,
    unmatched_only: bool,
) -> Result<Bindings, String> {
    // Both sides come from index scans that are usually already key-sorted, so
    // these sorts are near-linear (pattern-defeating quicksort detects sortedness).
    sort_rows(&mut left.rows, lk);
    #[cfg(not(target_arch = "wasm32"))]
    if unmatched_only && right.vars.len() > Row::new().inline_size() {
        // The condition has already been applied. Only membership matters,
        // so avoid sorting rows whose keys live in separate allocations.
        // Spend at most the pending output reservation on keys, then drop
        // the right rows before reserving the output.
        let capacity = left.rows.len().min(join.cap);
        let mut keys = Vec::new();
        if right.rows.len() <= capacity.saturating_mul(size_of::<Row>() / size_of::<Id>())
            && keys.try_reserve_exact(right.rows.len()).is_ok()
        {
            keys.extend(right.rows.iter().map(|row| row[rk]));
            drop(right);
            keys.sort_unstable();
            join.output.rows.reserve(capacity);
            let mut keys = keys.as_slice();
            let mut last = NO_ID;
            for row in left.rows {
                let key = row[lk];
                if key != last {
                    if budget::exhausted(join.output.rows.len()) {
                        break;
                    }
                    last = key;
                    while keys.first().is_some_and(|&k| k < key) {
                        keys = &keys[1..];
                    }
                }
                if keys.first() != Some(&key) {
                    join.emit_unmatched(row);
                    if join.output.rows.len() == join.cap {
                        break;
                    }
                }
            }
            return Ok(join.output);
        }
    }
    sort_rows(&mut right.rows, rk);
    let (l, r) = (&left.rows, &right.rows);
    join.output.rows.reserve(l.len().min(join.cap));
    let mut j = 0usize;
    let mut i = 0usize;
    'groups: while i < l.len() {
        // Coarse budget check once per key group.
        if budget::exhausted(join.output.rows.len()) {
            break;
        }
        let key = l[i][lk];
        let mut i2 = i + 1;
        while i2 < l.len() && l[i2][lk] == key {
            i2 += 1;
        }
        while j < r.len() && r[j][rk] < key {
            j += 1;
        }
        let mut j2 = j;
        while j2 < r.len() && r[j2][rk] == key {
            j2 += 1;
        }
        // With the condition already applied, a nonempty right run
        // rejects the entire left run, including every duplicate.
        if !unmatched_only || j == j2 {
            // Without a condition every pair is a row. Refuse a large group
            // before it is expanded.
            let pairs = (i2 - i).saturating_mul(j2 - j);
            if join.expr.is_none() && pairs > sjoin::GROUP_POLL {
                let rows = join.output.rows.len().saturating_add(pairs);
                budget::check_with_width(rows.min(join.cap), join.output.vars.len())?;
            }
            for lrow in &l[i..i2] {
                if join.emit(lrow, r[j..j2].iter())? {
                    break 'groups;
                }
            }
        }
        i = i2;
        j = j2;
    }
    Ok(join.output)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(super) mod unmatched_tests {
    use super::*;
    use crate::QueryBudget;
    use spargebra::SparqlParser;

    std::thread_local! {
        pub(in crate::exec) static COMBINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn unmatched_merge_moves_survivors_for_bounded_spilled_inputs() {
        let graph = Graph::new();
        let local = LocalVocab::default();
        let vars = |names: &[&str]| names.iter().map(|&v| Variable::new(v).unwrap()).collect();
        let witness = Variable::new("w").unwrap();
        let filter = Expression::Not(Box::new(Expression::Bound(witness.clone())));
        let test = Expression::Bound(Variable::new("test").unwrap());
        let not_test = Expression::Not(Box::new(test.clone()));
        let keys = [5, 3, 1, 3, 7, 1, 9];
        let limit = keys.len() * (size_of::<Row>() / size_of::<Id>());
        for (n, width, missing, expr, reuse) in [
            (limit, 5, false, None, true),
            (limit, 5, false, Some(&test), true),
            (limit, 5, false, Some(&not_test), true),
            (0, 5, false, None, true),
            (limit + 1, 5, false, None, false),
            (limit, 4, false, None, false),
            (limit, 5, true, None, false),
        ] {
            let run = |fast: bool| {
                let left = Bindings::unsorted(
                    vars(&["a", "k", "b", "c", "d"]),
                    keys.iter()
                        .enumerate()
                        .map(|(i, &key)| {
                            let mut row = Row::with_capacity(9);
                            row.extend_from_slice(&[i as Id + 1, key, 2, 3, 4]);
                            row
                        })
                        .collect(),
                );
                let survivor = left.rows[0].as_ptr();
                let scope = left.bnode_solution(0);
                let right = Bindings::unsorted(
                    vars(&["w", "test", "k", "x", "y"][..width]),
                    (0..n)
                        .map(|i| {
                            let key = [Id::MAX, 3, 2, 7][i % 4];
                            let w = if missing && i == 1 { NO_ID } else { 1 };
                            let t = if key == 3 { NO_ID } else { 2 };
                            Row::from_slice(&[w, t, key, 4, 5][..width])
                        })
                        .collect(),
                );
                let mut out = left_outer_join_impl(
                    &graph,
                    &local,
                    left,
                    right.into(),
                    expr,
                    usize::MAX,
                    fast.then_some(&witness),
                )
                .unwrap();
                apply_filter(&graph, &local, &mut out, &filter).unwrap();
                assert_ne!(out.bnode_solution(0), scope);
                let row = out.rows.iter().find(|row| row[1] == 5).unwrap();
                assert_eq!(row.as_ptr() == survivor, fast && reuse);
                out
            };
            let expected = run(false);
            let actual = run(true);
            assert_eq!(actual.vars, expected.vars);
            assert_eq!(actual.sorted_by, expected.sorted_by);
            assert_eq!(actual.rows, expected.rows);
        }
    }

    #[test]
    fn unmatched_merge_preserves_filter_on_uneven_left_rows() {
        let graph = Graph::new();
        let local = LocalVocab::default();
        let [k, label, w, extra] = ["k", "label", "w", "extra"].map(|v| Variable::new(v).unwrap());
        // Right-only values follow the actual left row, while BOUND uses the header.
        for row in [Row::from_slice(&[2]), Row::from_slice(&[2, 3, NO_ID])] {
            let run = |witness| {
                let left = Bindings::unsorted(
                    vec![k.clone(), label.clone()],
                    vec![Row::from_slice(&[1, 3]), row.clone()],
                );
                let right = Bindings::unsorted(
                    vec![k.clone(), w.clone(), extra.clone()],
                    vec![Row::from_slice(&[2, 4, NO_ID])],
                );
                let mut out =
                    left_outer_join_impl(&graph, &local, left, right.into(), None, usize::MAX, witness)
                        .unwrap();
                let filter = Expression::Not(Box::new(Expression::Bound(w.clone())));
                apply_filter(&graph, &local, &mut out, &filter).unwrap();
                out.rows
            };
            let expected = run(None);
            assert_eq!(expected.len(), 2);
            assert_eq!(run(Some(&w)), expected);
        }
    }

    #[test]
    fn unmatched_merge_declines_uneven_right_rows_before_filtering() {
        let [k, w, test] = ["k", "w", "test"].map(|v| Variable::new(v).unwrap());
        let left = Bindings::unsorted(vec![k.clone()], vec![]);
        let expr = Expression::Bound(test.clone());
        for (tail, condition) in [
            (&[2][..], None),
            (&[2, 3], Some(&expr)),
            (&[2, 3, 4, 5], Some(&expr)),
        ] {
            let rows = vec![Row::from_slice(&[1, 3, NO_ID]), Row::from_slice(tail)];
            let mut right =
                Bindings::unsorted(vec![k.clone(), w.clone(), test.clone()], rows.clone());
            assert!(!prepare_unmatched_merge(&left, &mut right, &w, condition));
            assert_eq!(right.rows, rows);
        }
    }

    #[test]
    fn unmatched_merge_matches_full_optional_then_filter() {
        let graph = Graph::load_str(
            "PREFIX : <urn:>
             :type :sub :root .
             :one a :type ; :refs :a .
             :two a :type ; :refs :b .
             :three a :type ; :list :c .
             :a :slot 1, 2, 4 .
             :b :slot 2, 3 .
             :c :first :one ; :second :one ; :third :other .",
            "turtle",
        )
        .unwrap();
        let check = |rhs: &str, filter: &str, captured: bool, skipped: usize| {
            let text = format!(
                "SELECT * WHERE {{
                    VALUES (?label ?k) {{ (1 3) (2 1) (3 1) (4 2) (5 3) }}
                    OPTIONAL {{ {rhs} }}
                    FILTER({filter})
                }}"
            );
            let spargebra::Query::Select { pattern, .. } =
                SparqlParser::new().parse_query(&text).unwrap()
            else {
                panic!()
            };
            let GraphPattern::Project { inner, .. } = pattern else {
                panic!()
            };
            let GraphPattern::Filter {
                expr,
                inner: optional,
            } = inner.as_ref()
            else {
                panic!()
            };
            let mut local = LocalVocab::default();
            if captured {
                local
                    .correlation
                    .insert(Variable::new("w").unwrap(), std::sync::Arc::new(Literal::from(1).into()));
            }
            COMBINED.take();
            let mut expected = eval_graph_pattern(&graph, &mut local, optional).unwrap();
            apply_filter(&graph, &local, &mut expected, expr).unwrap();

            // Count real row combinations, including those later rejected.
            let full = COMBINED.take();
            let actual = eval_graph_pattern(&graph, &mut local, &inner).unwrap();
            assert_eq!(COMBINED.take() + skipped, full, "{text}");
            assert_eq!(actual.vars, expected.vars, "{text}");
            assert_eq!(actual.sorted_by, expected.sorted_by, "{text}");
            assert_eq!(actual.rows, expected.rows, "{text}");
        };
        let values =
            "VALUES (?w ?k ?test ?extra) { (9 1 UNDEF 1) (9 1 UNDEF 1) (7 2 3 2) (8 1 5 3) }";
        let filtered = format!("{values} FILTER(!BOUND(?test))");
        for (rhs, skipped) in [
            (values, 7),
            (&filtered, 7),
            (&format!("{values} FILTER(BOUND(?test))"), 7),
            (
                "VALUES (?w ?k) { (9 1) (7 2) }
                 OPTIONAL { VALUES (?w ?flag) { (7 1) (7 2) } }
                 FILTER(!BOUND(?flag))",
                4,
            ),
            (&format!("{values} FILTER(BOUND(?label))"), 0),
            (&format!("{values} FILTER(?test = 3)"), 0),
            ("VALUES (?w ?k) { (1 1) (UNDEF 1) }", 0),
            ("VALUES (?w ?k) { (1 1) (2 UNDEF) }", 0),
            ("VALUES (?w ?k ?label) { (1 1 2) }", 0),
            ("VALUES ?w { 1 2 }", 0),
        ] {
            check(rhs, "!BOUND(?w)", false, skipped);
        }
        // Two wide BGPs with the witness in opposite positions. Pruning
        // skips all six inner matches and all nine outer candidates.
        let wide = "?type <urn:sub> <urn:root> . ?w a ?type ; <urn:refs> ?bag .
                    ?bag ?member ?k
                    OPTIONAL {
                        ?kind <urn:sub> <urn:root> . ?flag a ?kind ; <urn:list> ?list .
                        ?list ?slot ?w
                    } FILTER(!BOUND(?flag))";
        check(wide, "!BOUND(?w)", false, 15);
        check(wide, "!BOUND(?w)", true, 0);
        let nested = |tail: &str| {
            format!(
                "VALUES (?w ?k ?a ?b ?c) {{
                     (9 1 1 2 3) (7 2 1 2 3) (7 2 1 2 3) (11 3 1 2 3) (8 4 1 2 3)
                 }}
                 OPTIONAL {{ {tail} }} FILTER(!BOUND(?flag))"
            )
        };
        let matches = nested("VALUES (?w ?flag) { (7 1) (7 2) }");
        // Keep all four inner matches. Only the outer merge skips candidates.
        check(&matches, "!BOUND(?w)", false, 8);
        // Ordered and alternating witnesses with a narrow tail keep the
        // linear inner merge. Only the five outer candidates may be skipped.
        for (n, repeats) in [(5_usize, 2), (1024, 1)] {
            for witnesses in [
                (1..=n).map(|i| i.div_ceil(repeats)).collect::<Vec<_>>(),
                (1..=n).rev().map(|i| i.div_ceil(repeats)).collect(),
                (1..=n).map(|i| 1 + i % 2).collect(),
            ] {
                let hits = witnesses.iter().filter(|&&w| w % 2 == 0).count();
                let mut middle = String::new();
                let mut tail = String::new();
                for (i, w) in (1..=n).zip(witnesses) {
                    middle.push_str(&format!("({i} {w} 1 2 3) "));
                    if i % 2 == 0 {
                        tail.push_str(&format!("({i} 1) "));
                    }
                }
                let rhs = format!(
                    "VALUES (?k ?w ?a ?b ?c) {{ {middle} }}
                     OPTIONAL {{ VALUES (?w ?flag) {{ {tail} }} }} FILTER(!BOUND(?flag))"
                );
                check(&rhs, "!BOUND(?w)", false, 5);
                // With a spilled tail the same distributions use the bitmaps.
                let wide = rhs.replace("} FILTER", "VALUES (?x ?y ?z) { (4 5 6) } } FILTER");
                check(&wide, "!BOUND(?w)", false, 5 + hits);
            }
        }
        // Repeated witnesses can use bounded membership. Check both span
        // limits and the single-key, fully bound requirements on wide rows.
        let dense = nested("VALUES (?w ?flag ?x ?y ?z) { (7 1 2 3 4) (7 2 2 3 4) }");
        check(&dense, "!BOUND(?w)", false, 12);
        for (rhs, skipped) in [
            (dense.replace("(7 2 2 3 4)", "(10000 2 2 3 4)"), 6),
            (dense.replace("(8 4 1 2 3)", "(8 10000 1 2 3)"), 8),
            (dense.replace("(7 1 2 3 4)", "(7 UNDEF 2 3 4)"), 8),
            (dense.replace("(7 1 2 3 4)", "(UNDEF 1 2 3 4)"), 8),
            (dense.replace("(9 1 1", "(9 UNDEF 1"), 0),
            (dense.replace("?k", "?other"), 0),
            (dense.replace("?x", "?a"), 6),
            (dense.replace("?x", "?label"), 0),
            (dense.replace("!BOUND(?flag)", "!BOUND(?a)"), 8),
            (dense.replace("!BOUND(?flag)", "BOUND(?flag)"), 8),
        ] {
            check(&rhs, "!BOUND(?w)", false, skipped);
        }
        check(&matches, "!BOUND(?w)", true, 0);
        check(
            &matches.replace("(9 1 1", "(9 UNDEF 1"),
            "!BOUND(?w)",
            false,
            0,
        );
        check(
            &matches.replace("(9 1 1", "(UNDEF 1 1"),
            "!BOUND(?w)",
            false,
            10,
        );
        check(&matches.replace("(8 4 1 2 3)", ""), "!BOUND(?w)", false, 8);
        for (tail, skipped) in [
            ("VALUES (?w ?flag) { (9 1) (9 1) (11 2) }", 8),
            ("VALUES (?w ?flag) { (7 UNDEF) (7 2) }", 8),
            ("VALUES (?w ?flag) { (UNDEF 1) }", 6),
            ("VALUES (?w ?flag ?label) { (7 1 4) }", 0),
            ("VALUES (?w ?flag ?a) { (7 1 2) }", 6),
            ("VALUES (?x ?w ?flag) { (2 7 1) (3 7 2) }", 8),
            ("VALUES (?w ?flag) { (7 1) (7 2) (7 3) (7 4) (7 5) }", 14),
            ("VALUES (?w ?flag) { (7 1) } FILTER(?flag = 1)", 6),
            (
                "VALUES (?w ?flag) { (7 1) (7 2) (7 3) (7 4) (7 5) (7 6) }",
                16,
            ),
        ] {
            check(&nested(tail), "!BOUND(?w)", false, skipped);
        }
        check(values, "BOUND(?w)", false, 0);
        check(values, "!BOUND(?label)", false, 0);
        check(values, "!BOUND(?k)", false, 0);
        check(values, "!BOUND(?w)", true, 0);
        for limits in [
            QueryBudget {
                max_rows: Some(32),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(4096),
                ..Default::default()
            },
            QueryBudget {
                strict_numeric_capacity: true,
                ..Default::default()
            },
        ] {
            budget::with_budget(&limits, || {
                check(&filtered, "!BOUND(?w)", false, 0);
                check(wide, "!BOUND(?w)", false, 0);
                check(&matches, "!BOUND(?w)", false, 0);
            });
        }
        budget::with_budget(&QueryBudget::cancelled_by(Default::default()), || {
            check(&filtered, "!BOUND(?w)", false, 7);
            check(&matches, "!BOUND(?w)", false, 8);
        });
        let _trace = trace::install();
        check(wide, "!BOUND(?w)", false, 0);
        check(&matches, "!BOUND(?w)", false, 0);
        check(&filtered, "!BOUND(?w)", false, 0);
    }
}
