use super::*;
use sparq_core::store::TripleStore;

// ---- Sargable numeric filters (pushed into the scan) -------------------------

/// A numeric comparison `value OP threshold` that can be pushed down into a
/// pattern scan (FILTER predicate evaluated inline, in the column's sorted order,
/// so the numeric access is sequential rather than a random dictionary gather —
/// the layout fix the hardware research measured as an 8–15× win).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum NumCmp {
    Gt(f64),
    Ge(f64),
    Lt(f64),
    Le(f64),
    Eq(f64),
    /// Two or more of the comparisons above at once.
    Between(Interval),
    /// Equal to one of these values. An unused place repeats the first.
    OneOf([f64; LIST]),
}

/// The most numbers of a list that a scan compares with. It tests all of them
/// for each row, without a branch.
const LIST: usize = 8;

/// The numbers between two ends, each with whether it is one of them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Interval {
    low: f64,
    from: bool,
    high: f64,
    to: bool,
}

impl NumCmp {
    /// Human-readable comparison for EXPLAIN output, e.g. `> 28`.
    pub(crate) fn render(&self) -> String {
        match *self {
            NumCmp::Gt(t) => format!("> {t}"),
            NumCmp::Ge(t) => format!(">= {t}"),
            NumCmp::Lt(t) => format!("< {t}"),
            NumCmp::Le(t) => format!("<= {t}"),
            NumCmp::Eq(t) => format!("= {t}"),
            NumCmp::Between(Interval { low, from, high, to }) => {
                let open = |end: bool| if end { "=" } else { "" };
                format!(">{} {low} and <{} {high}", open(from), open(to))
            }
            NumCmp::OneOf(values) => {
                let mut text = format!("in ({}", values[0]);
                for v in values.iter().filter(|v| **v != values[0]) {
                    text.push_str(&format!(", {v}"));
                }
                text + ")"
            }
        }
    }

    #[inline]
    pub(super) fn test(&self, x: f64) -> bool {
        match *self {
            NumCmp::Gt(t) => x > t,
            NumCmp::Ge(t) => x >= t,
            NumCmp::Lt(t) => x < t,
            NumCmp::Le(t) => x <= t,
            NumCmp::Eq(t) => x == t,
            NumCmp::Between(Interval { low, from, high, to }) => {
                (x > low || from && x == low) && (x < high || to && x == high)
            }
            NumCmp::OneOf(values) => values.iter().fold(false, |found, t| found | (x == *t)),
        }
    }

    /// The numbers that pass, unless the comparison is with single values.
    fn interval(self) -> Option<Interval> {
        let all = Interval { low: f64::NEG_INFINITY, from: true, high: f64::INFINITY, to: true };
        let interval = match self {
            NumCmp::Gt(low) => Interval { low, from: false, ..all },
            NumCmp::Ge(low) => Interval { low, ..all },
            NumCmp::Lt(high) => Interval { high, to: false, ..all },
            NumCmp::Le(high) => Interval { high, ..all },
            NumCmp::Between(interval) => interval,
            NumCmp::Eq(_) | NumCmp::OneOf(_) => return None,
        };
        // No number is on either side of a NaN.
        (!interval.low.is_nan() && !interval.high.is_nan()).then_some(interval)
    }

    /// The comparison that passes when both do. The result can be empty.
    pub(super) fn and(self, other: Self) -> Option<Self> {
        let (a, b) = (self.interval()?, other.interval()?);
        let (low, from) = if a.low > b.low || (a.low == b.low && !a.from) {
            (a.low, a.from)
        } else {
            (b.low, b.from)
        };
        let (high, to) = if a.high < b.high || (a.high == b.high && !a.to) {
            (a.high, a.to)
        } else {
            (b.high, b.to)
        };
        Some(NumCmp::Between(Interval { low, from, high, to }))
    }
}

/// A comparison operator for temporal pushdown and numeric vector selections.
#[derive(Clone, Copy)]
pub(crate) enum CmpOp {
    Gt,
    Ge,
    Lt,
    Le,
    Eq,
}

impl CmpOp {
    #[inline]
    pub(crate) fn eval(self, o: Ordering) -> bool {
        match self {
            CmpOp::Gt => o == Ordering::Greater,
            CmpOp::Ge => o != Ordering::Less,
            CmpOp::Lt => o == Ordering::Less,
            CmpOp::Le => o != Ordering::Greater,
            CmpOp::Eq => o == Ordering::Equal,
        }
    }

    pub(super) fn render(self) -> &'static str {
        match self {
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Eq => "=",
        }
    }
}

/// A sargable FILTER predicate pushed down into a pattern scan: numeric (via the f64
/// `numerics` cache) or temporal (via exact borrowed dateTime/date lexicals vs a
/// temporal constant).
#[derive(Clone, Copy)]
pub(crate) enum ScanCmp<'a> {
    /// A predicate is always an IRI, so dictionary identity is exact.
    #[cfg(feature = "algebra-rewrite")]
    Predicate(Id),
    Num(NumCmp),
    /// `value OP temporal-constant`. A row passes when the comparison is DECIDABLE and
    /// satisfies the operator; an indeterminate (mixed-timezone window), cross-family
    /// (dateTime vs date) or non-temporal operand is a FILTER type error — the row is
    /// excluded, which `false` reproduces exactly. (For `=`, cross-family is "known
    /// different" rather than an error — also excluded, also `false`.)
    /// The cached approximate key of the constant (when it has one) only lets
    /// [`temporal_cmp_of_id`] skip the exact key for rows far from the constant.
    Temp(CmpOp, ExactTemporal<'a>, Option<Temporal>),
    /// Two comparisons with a time, usually the ends of a period.
    Times([(CmpOp, ExactTemporal<'a>, Option<Temporal>); 2]),
}

impl ScanCmp<'_> {
    /// Human-readable comparison for EXPLAIN output, e.g. `> 28`.
    pub(crate) fn render(&self) -> String {
        match *self {
            #[cfg(feature = "algebra-rewrite")]
            ScanCmp::Predicate(id) => format!("predicate ID = {id}"),
            ScanCmp::Num(c) => c.render(),
            ScanCmp::Temp(op, t, _) => format!("{} exact temporal {:?}", op.render(), t.timeline),
            ScanCmp::Times([(a, s, _), (b, t, _)]) => {
                format!("{} exact temporal {:?} and {} {:?}", a.render(), s.timeline, b.render(), t.timeline)
            }
        }
    }

    /// Whether an inline integer passes exactly when it lies in the range of
    /// [`inline_pass_values`].
    pub(super) fn is_range(&self) -> bool {
        !matches!(self, ScanCmp::Num(NumCmp::OneOf(_)))
    }

    /// One comparison for two on the same column.
    pub(super) fn and(self, other: Self) -> Option<Self> {
        match (self, other) {
            (ScanCmp::Num(a), ScanCmp::Num(b)) => Some(ScanCmp::Num(a.and(b)?)),
            (ScanCmp::Temp(a, s, u), ScanCmp::Temp(b, t, v)) => Some(ScanCmp::Times([(a, s, u), (b, t, v)])),
            _ => None,
        }
    }

    /// Evaluates the pushed-down predicate against one scanned column id, through the
    /// numeric cache or exact borrowed temporal key; no term is materialised.
    #[inline]
    pub(super) fn test_id(&self, graph: &Graph, id: Id) -> bool {
        match *self {
            #[cfg(feature = "algebra-rewrite")]
            ScanCmp::Predicate(expected) => id == expected,
            ScanCmp::Num(c) => graph.numeric_value(id).is_some_and(|x| c.test(x)),
            ScanCmp::Temp(op, t, approx) => temporal_cmp_of_id(graph, id, t, approx).is_some_and(|o| op.eval(o)),
            ScanCmp::Times(ref both) => both
                .iter()
                .all(|&(op, t, approx)| temporal_cmp_of_id(graph, id, t, approx).is_some_and(|o| op.eval(o))),
        }
    }
}

/// The first and the last inline integer (within `[0, INLINE_MAX]`) that can
/// satisfy the comparison, or `None` if none can. Used to range-prune a
/// scan whose filter column holds inline integers (which sort by value). A TEMPORAL
/// predicate over an all-inline (integer) column is a type error on every row —
/// `None`, the empty range.
pub(super) fn inline_pass_values(cmp: ScanCmp) -> Option<(u32, u32)> {
    let cmp = match cmp {
        ScanCmp::Num(c) => c,
        _ => return None,
    };
    let max = dict::INLINE_BASE - 1;
    // Out of range, a conversion gives the closest integer.
    let from = |t: f64, equal: bool| if equal { t.ceil() as i64 } else { (t.floor() as i64).saturating_add(1) };
    let to = |t: f64, equal: bool| if equal { t.floor() as i64 } else { (t.ceil() as i64).saturating_sub(1) };
    let (lo, hi) = match cmp {
        NumCmp::Eq(t) if t.is_nan() => return None,
        NumCmp::Eq(t) => (from(t, true), to(t, true)),
        NumCmp::OneOf(values) => {
            let whole = values.iter().filter(|t| t.fract() == 0.0 && (0.0..=f64::from(max)).contains(*t));
            whole.fold((i64::MAX, 0), |(lo, hi), t| (lo.min(*t as i64), hi.max(*t as i64)))
        }
        _ => {
            let Interval { low, from: first, high, to: last } = cmp.interval()?;
            (from(low, first), to(high, last))
        }
    };
    let (lo, hi) = (lo.max(0), hi.min(max.into()));
    (lo <= hi).then_some((lo as u32, hi as u32))
}

/// How many threads a scan of so many rows uses.
fn scan_threads(rows: usize) -> usize {
    #[cfg(feature = "parallel")]
    if rows >= PAR_THRESHOLD {
        return rayon::current_num_threads();
    }
    let _ = rows;
    1
}

/// The first and the last id that can pass, if the column has only inline
/// integers. An index has them next to each other.
pub(super) fn passing_ids(store: &TripleStore, id_pat: &IdPattern, (pos, cmp): (usize, ScanCmp)) -> Option<(Id, Id)> {
    if store.count_between(id_pat, pos, (0, dict::INLINE_BASE - 1))? != 0 {
        return None;
    }
    // No triple has the id 0.
    let id = |v| dict::INLINE_BASE + v;
    Some(inline_pass_values(cmp).map_or((0, 0), |(first, last)| (id(first), id(last))))
}

/// How many rows a scan has to read for a filter, if an index has them next to
/// each other. See [`passing_ids`].
pub(crate) fn passing_rows(store: &TripleStore, id_pat: &IdPattern, filter: (usize, ScanCmp)) -> Option<usize> {
    store.count_between(id_pat, filter.0, passing_ids(store, id_pat, filter)?)
}

/// The column to ask a scan to sort by. `join` is the one that suits the next join.
///
/// Integers can be sorted again after the filter, see [`filtered_scan`]. The other
/// values are read from the dictionary, which is faster in their own order.
pub(crate) fn filtered_sort(
    store: &TripleStore,
    id_pat: &IdPattern,
    filter: Option<(usize, ScanCmp)>,
    join: Option<usize>,
) -> Option<usize> {
    let col = filter.map(|(col, _)| col);
    match join {
        Some(_) if filter.is_none_or(|filter| passing_ids(store, id_pat, filter).is_some()) => join,
        _ => col,
    }
}

/// The rows of a scan in the order that `sort_col` asks for, perhaps without
/// some that fail the filter.
pub(super) fn filtered_scan<'a>(
    store: &'a TripleStore,
    id_pat: &IdPattern,
    sort_col: Option<usize>,
    filter: Option<(usize, ScanCmp)>,
) -> sparq_core::store::Scan<'a> {
    let part = filter.and_then(|filter| {
        let ids = passing_ids(store, id_pat, filter)?;
        let perm = store.scan_order(id_pat, sort_col);
        // Sorting a row costs about as much as testing one, but uses one thread.
        // The browser has too few indexes for this.
        let cheaper = store.scan_order(id_pat, Some(filter.0)) == perm || cfg!(not(target_arch = "wasm32")) && {
            let rows = store.estimate(id_pat);
            store.count_between(id_pat, filter.0, ids)? <= rows / (2 * scan_threads(rows))
        };
        cheaper.then(|| store.scan_between(id_pat, filter.0, ids))?.map(|scan| scan.into_order(perm))
    });
    part.unwrap_or_else(|| match sort_col {
        Some(col) => store.scan_sorted(id_pat, col),
        None => store.scan(id_pat),
    })
}

/// Share the actual sort and inclusive inline bounds between bindings and JSON.
/// A sorted batch starting with an inline id is entirely inline, even if an
/// earlier batch contained dictionary ids. Mixed batches still need the row test.
pub(super) fn pruned_scan_rows<'a>(
    scan: &'a sparq_core::store::Scan<'_>,
    id_pat: &IdPattern,
    filter: Option<(usize, ScanCmp<'_>)>,
) -> (Option<usize>, &'a [[Id; 3]]) {
    // Compact indexes may not provide the requested sort. Only the first
    // unbound column in the actual permutation can be binary-searched.
    let order = scan.perm.order();
    let Some(col) = order.iter().position(|&c| id_pat[c].is_none()) else {
        return (None, &scan.rows);
    };
    let sort = Some(order[col]);
    let rows = scan.rows.as_ref();
    let Some((pos, cmp)) = filter else {
        return (sort, rows);
    };
    if sort != Some(pos) || !rows.first().is_some_and(|r| dict::is_inline(r[col])) {
        return (sort, rows);
    }
    let Some((lo, hi)) = inline_pass_values(cmp) else {
        return (sort, &[]);
    };
    let start = rows.partition_point(|r| r[col] < dict::INLINE_BASE + lo);
    let end = rows.partition_point(|r| r[col] <= dict::INLINE_BASE + hi);
    (sort, &rows[start..end])
}

/// The value of a numeric constant, and whether the float tier could round it. See
/// [`cache_is_exact`].
fn lit_num(e: &Expression) -> Option<(f64, bool)> {
    match e {
        Expression::Literal(l) if is_numeric_dt(l) => {
            // Decimal admission checks the precision and magnitude of the
            // threshold. Retain the conservative check for other numeric types.
            let v = numeric_cache_f64(l)?;
            let dt = l.datatype();
            if dt != xsd::DECIMAL && sparq_core::decimal_needs_exact_comparison(l.value()) {
                return None;
            }
            // XPath compares an `xs:float` against a non-double operand in the FLOAT tier,
            // which the untyped f64 cache cannot reproduce (`"0.1"^^xsd:float = 0.1` is
            // true; their f64 images differ). A FLOAT constant is never pushed down (any
            // integer/decimal row would need f32 promotion); an integer/decimal constant
            // is unsafe only if it is not exactly an `f32`, and only against a float row.
            // A double constant promotes every row to double: the f64 compare is exact.
            if dt == xsd::FLOAT {
                return None;
            }
            Some((v, dt != xsd::DOUBLE && f64::from(v as f32) != v))
        }
        _ => None,
    }
}

/// The scan must cover all exact values and respect float promotion.
fn cache_is_exact(graph: &Graph, float_tier_rounds: bool) -> bool {
    !graph.has_decimal_needing_exact_comparison() && !(float_tier_rounds && graph.has_float_literal())
}

/// `?v IN (1, 2)` or `?v = 1 || ?v = 2` with up to [`LIST`] numbers.
fn extract_list(graph: &Graph, e: &Expression) -> Option<(Variable, NumCmp)> {
    fn collect<'a>(e: &'a Expression, add: &mut dyn FnMut(&Expression) -> Option<()>) -> Option<&'a Variable> {
        match e {
            Expression::In(v, list) if !list.is_empty() && list.len() <= LIST => {
                let Expression::Variable(v) = v.as_ref() else { return None };
                list.iter().try_for_each(add).map(|()| v)
            }
            Expression::Equal(a, b) => {
                let (v, constant) = match (a.as_ref(), b.as_ref()) {
                    (Expression::Variable(v), c) | (c, Expression::Variable(v)) => (v, c),
                    _ => return None,
                };
                add(constant).map(|()| v)
            }
            // The right side is short in a chain, so its variable decides first.
            Expression::Or(a, b) => {
                let v = collect(b, add)?;
                (collect(a, add)? == v).then_some(v)
            }
            _ => None,
        }
    }
    if budget::full_comparison() || !matches!(e, Expression::In(..) | Expression::Or(..)) {
        return None;
    }
    let mut values = [0.0; LIST];
    let mut n = 0;
    let mut rounds = false;
    let var = collect(e, &mut |constant| {
        let (value, float_tier_rounds) = lit_num(constant)?;
        *values.get_mut(n)? = value;
        n += 1;
        rounds |= float_tier_rounds;
        Some(())
    })?;
    let first = values[0];
    values[n..].fill(first);
    cache_is_exact(graph, rounds).then(|| (var.clone(), NumCmp::OneOf(values)))
}

/// The comparison of a variable with constants that a scan can make.
pub(super) fn extract_comparison<'a>(graph: &Graph, e: &'a Expression) -> Option<(Variable, ScanCmp<'a>)> {
    extract_sargable(graph, e).or_else(|| extract_list(graph, e).map(|(var, list)| (var, ScanCmp::Num(list))))
}

/// Recognises a FILTER of the form `?v OP constant` (or the symmetric
/// `constant OP ?v`) over a numeric or temporal constant, returning the variable
/// and the comparison to push down.
///
/// A cache-only scan would drop valid exact numerics that miss the cache.
/// [`Graph::has_decimal_needing_exact_comparison`] sends those comparisons
/// to the general evaluator. Temporal pushdown is independent.
pub(super) fn extract_sargable<'a>(graph: &Graph, e: &'a Expression) -> Option<(Variable, ScanCmp<'a>)> {
    if budget::full_comparison() { return None; }
    // A well-formed dateTime/dateTimeStamp/date constant: its cached-comparable value.
    // (The runtime compare through the cache is bit-identical to the per-row parse, so
    // no precision guard is needed — unlike the f64 numeric threshold above.)
    fn lit_temp(e: &Expression) -> Option<ExactTemporal<'_>> {
        match e {
            Expression::Literal(l) => temporal_of_lit(l),
            _ => None,
        }
    }
    fn var_of(e: &Expression) -> Option<Variable> {
        match e {
            Expression::Variable(v) => Some(v.clone()),
            _ => None,
        }
    }
    // (left, right, op-if-var-on-left, op-if-var-on-right)
    let (l, r, on_left, on_right): (&Expression, &Expression, CmpOp, CmpOp) = match e {
        Expression::Greater(l, r) => (l, r, CmpOp::Gt, CmpOp::Lt),
        Expression::GreaterOrEqual(l, r) => (l, r, CmpOp::Ge, CmpOp::Le),
        Expression::Less(l, r) => (l, r, CmpOp::Lt, CmpOp::Gt),
        Expression::LessOrEqual(l, r) => (l, r, CmpOp::Le, CmpOp::Ge),
        Expression::Equal(l, r) => (l, r, CmpOp::Eq, CmpOp::Eq),
        _ => return None,
    };
    let num_cmp = |op: CmpOp, t: f64| -> ScanCmp {
        ScanCmp::Num(match op {
            CmpOp::Gt => NumCmp::Gt(t),
            CmpOp::Ge => NumCmp::Ge(t),
            CmpOp::Lt => NumCmp::Lt(t),
            CmpOp::Le => NumCmp::Le(t),
            CmpOp::Eq => NumCmp::Eq(t),
        })
    };
    for (var, konst, op) in [(l, r, on_left), (r, l, on_right)] {
        let Some(v) = var_of(var) else { continue };
        if let Some((c, float_tier_rounds)) = lit_num(konst) {
            if cache_is_exact(graph, float_tier_rounds) {
                return Some((v, num_cmp(op, c)));
            }
            continue;
        }
        if let Some(t) = lit_temp(konst) {
            let approx = match konst {
                Expression::Literal(l) => Temporal::of_lit(l.value(), l.datatype().as_str()),
                _ => None,
            };
            return Some((v, ScanCmp::Temp(op, t, approx)));
        }
    }
    None
}

/// The canonical position (0=subject, 1=predicate, 2=object) of a variable in a
/// triple pattern, if it occurs there.
pub(super) fn pattern_var_pos(tp: &TriplePattern, var: &Variable) -> Option<usize> {
    if matches!(&tp.subject, TermPattern::Variable(v) if v == var) {
        return Some(0);
    }
    if matches!(&tp.predicate, NamedNodePattern::Variable(v) if v == var) {
        return Some(1);
    }
    if matches!(&tp.object, TermPattern::Variable(v) if v == var) {
        return Some(2);
    }
    None
}

#[cfg(all(test, feature = "value-join"))]
thread_local! {
    pub(super) static SCAN_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Splits FILTERs into per-pattern sargable numeric predicates (pushed into the
/// scan of the first pattern that binds the variable) and the residual filters
/// (applied normally afterwards). Several bounds of one variable share a scan.
pub(crate) fn split_sargable<'a>(graph: &Graph, patterns: &[TriplePattern], filters: &'a [Expression]) -> (Vec<Option<(usize, ScanCmp<'a>)>>, Vec<Expression>) {
    // zk-trace: a sargable FILTER pushed into the scan would make the scan
    // record only the POST-filter rows (the rows that PASSED), losing the
    // FILTER obligation and under-capturing the input set — the proof must
    // witness the operand of every filtered row and the rows it excluded.
    // Keep every filter residual while recording, so it flows through
    // apply_filter (one FilterObligation) over the FULL unfiltered scan set.
    // Result-equivalent; only the plan changes (zk module docs).
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return (vec![None; patterns.len()], filters.to_vec());
    }
    let mut pat_filters: Vec<Option<(usize, ScanCmp)>> = vec![None; patterns.len()];
    let mut residual = Vec::new();
    let mut free_slots = patterns.len();
    for f in filters {
        let conditions = split_and(f);
        let mut rest = Vec::new();
        for &e in &conditions {
            // Once every scan is filtered, later equalities stay residual.
            // Keep the original capacity checks under an active budget.
            let full = cfg!(feature = "value-join") && free_slots == 0 && !budget::active();
            // An equality next to other conditions can still seed the group.
            let seed = cfg!(feature = "value-join") && conditions.len() > 1 && matches!(e, Expression::Equal(..));
            if seed || (full && !is_bound(e)) || !push(graph, patterns, &mut pat_filters, &mut free_slots, e) {
                rest.push(e);
            }
        }
        if rest.len() == conditions.len() {
            residual.push(f.clone());
        } else {
            let and = |a, b: Expression| Expression::And(Box::new(a), Box::new(b));
            residual.extend(rest.into_iter().cloned().reduce(and));
        }
    }
    (pat_filters, residual)
}

/// Pushes one condition into the scan of a pattern, if a scan can test it.
fn push<'a>(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &mut [Option<(usize, ScanCmp<'a>)>],
    free_slots: &mut usize,
    e: &'a Expression,
) -> bool {
    #[cfg(all(test, feature = "value-join"))]
    SCAN_COMPARISONS.set(SCAN_COMPARISONS.get() + 1);
    let Some((var, cmp)) = extract_comparison(graph, e) else { return false };
    let mut pushed = false;
    for (tp, slot) in patterns.iter().zip(pat_filters) {
        let Some(pos) = pattern_var_pos(tp, &var) else { continue };
        match slot {
            None => {
                *slot = Some((pos, cmp));
                *free_slots -= 1;
                return true;
            }
            // The other end of a range also narrows the scan of its first end.
            Some((p, first)) if !pushed && *p == pos => {
                if let Some(both) = first.and(cmp) {
                    *first = both;
                    pushed = true;
                }
            }
            Some(_) => {}
        }
    }
    pushed
}

/// Whether a comparison leaves one side open. Two of them can make a range.
fn is_bound(e: &Expression) -> bool {
    matches!(
        e,
        Expression::Greater(..) | Expression::GreaterOrEqual(..) | Expression::Less(..) | Expression::LessOrEqual(..)
    )
}
