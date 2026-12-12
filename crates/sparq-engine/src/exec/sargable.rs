use super::*;

// ---- Sargable numeric filters (pushed into the scan) -------------------------

/// A numeric comparison `value OP threshold` that can be pushed down into a
/// pattern scan (FILTER predicate evaluated inline, in the column's sorted order,
/// keeping numeric cache access sequential).
#[derive(Clone, Copy)]
pub(crate) enum NumCmp {
    Gt(f64),
    Ge(f64),
    Lt(f64),
    Le(f64),
    Eq(f64),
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
        }
    }
}

/// A comparison operator, for the temporal pushed-down predicate.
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
    fn numeric(self, t: f64) -> NumCmp {
        match self {
            CmpOp::Gt => NumCmp::Gt(t),
            CmpOp::Ge => NumCmp::Ge(t),
            CmpOp::Lt => NumCmp::Lt(t),
            CmpOp::Le => NumCmp::Le(t),
            CmpOp::Eq => NumCmp::Eq(t),
        }
    }

    #[inline]
    pub(super) fn eval(self, o: Ordering) -> bool {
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
    Num(NumCmp),
    Range(NumericRange<'a>),
    /// `value OP temporal-constant`. A row passes when the comparison is DECIDABLE and
    /// satisfies the operator; an indeterminate (mixed-timezone window), cross-family
    /// (dateTime vs date) or non-temporal operand is a FILTER type error — the row is
    /// excluded, which `false` reproduces exactly. (For `=`, cross-family is "known
    /// different" rather than an error — also excluded, also `false`.)
    /// The cached approximate key of the constant (when it has one) only lets
    /// [`temporal_cmp_of_id`] skip the exact key for rows far from the constant.
    Temp(CmpOp, ExactTemporal<'a>, Option<Temporal>),
}

impl ScanCmp<'_> {
    /// Human-readable comparison for EXPLAIN output, e.g. `> 28`.
    pub(crate) fn render(&self) -> String {
        match *self {
            ScanCmp::Num(c) => c.render(),
            ScanCmp::Range(r) => r.op.numeric(r.threshold).render(),
            ScanCmp::Temp(op, t, _) => format!("{} exact temporal {:?}", op.render(), t.timeline),
        }
    }

    /// Evaluates the pushed-down predicate against one scanned column id, through the
    /// numeric cache or exact borrowed temporal key; no term is materialised.
    #[inline]
    pub(super) fn test_id(&self, graph: &Graph, id: Id) -> bool {
        self.test_cached(graph, id, &mut RangeMemo::default())
    }

    // Keep the numeric probe in the row loop, including the JSON worker.
    #[inline(always)]
    pub(super) fn test_cached(&self, graph: &Graph, id: Id, memo: &mut RangeMemo) -> bool {
        match *self {
            ScanCmp::Range(r) => r.test_id(graph, id, memo),
            ScanCmp::Num(c) => graph.numeric_value(id).is_some_and(|x| c.test(x)),
            ScanCmp::Temp(op, t, approx) => temporal_cmp_of_id(graph, id, t, approx).is_some_and(|o| op.eval(o)),
        }
    }
}

/// The inclusive range of inline-integer *values* `[lo, hi]` (within `[0, INLINE_MAX]`)
/// that satisfy the comparison, or `None` if no integer can. Used to range-prune a
/// scan whose filter column holds inline integers (which sort by value). A TEMPORAL
/// predicate over an all-inline (integer) column is a type error on every row —
/// `None`, the empty range.
pub(super) fn inline_pass_values(cmp: ScanCmp) -> Option<(u32, u32)> {
    let cmp = match cmp {
        ScanCmp::Num(c) => c,
        ScanCmp::Range(r) => r.op.numeric(r.threshold),
        ScanCmp::Temp(..) => return None,
    };
    let max = (dict::INLINE_BASE - 1) as i64;
    let (lo, hi): (i64, i64) = match cmp {
        NumCmp::Gt(t) => (t.floor() as i64 + 1, max),
        NumCmp::Ge(t) => (t.ceil() as i64, max),
        NumCmp::Lt(t) => (0, t.ceil() as i64 - 1),
        NumCmp::Le(t) => (0, t.floor() as i64),
        NumCmp::Eq(t) => {
            if t.fract() != 0.0 || t < 0.0 || t > max as f64 {
                return None;
            }
            let v = t as i64;
            (v, v)
        }
    };
    let (lo, hi) = (lo.max(0), hi.min(max));
    (lo <= hi).then_some((lo as u32, hi as u32))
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

/// Only the SELECT entry points can choose this plan. A matching subtree
/// inside a slice, join, EXISTS or other consumer must keep the usual plan:
/// even changing scan order can change which errors and calls are observed.
pub(super) struct ProjectedRange<'a> {
    pub(super) pattern: &'a TriplePattern,
    pub(super) variables: &'a [Variable],
    pub(super) range: NumericRange<'a>,
}

impl<'a> ProjectedRange<'a> {
    pub(super) fn filter(&self) -> (usize, ScanCmp<'a>) {
        (2, ScanCmp::Range(self.range))
    }
}

pub(super) fn projected_range(p: &GraphPattern) -> Option<ProjectedRange<'_>> {
    let GraphPattern::Project { inner, variables } = p else {
        return None;
    };
    let GraphPattern::Filter { expr, inner } = inner.as_ref() else {
        return None;
    };
    let GraphPattern::Bgp { patterns } = inner.as_ref() else {
        return None;
    };
    let [pattern] = patterns.as_slice() else {
        return None;
    };
    let (left, right, forward, reverse) = comparison(expr)?;
    // Equality predicates retain the ordinary cached scan, including on
    // columns with many distinct nonnumeric values.
    if matches!(forward, CmpOp::Eq) {
        return None;
    }
    let TermPattern::Variable(object) = &pattern.object else {
        return None;
    };
    match &pattern.subject {
        TermPattern::NamedNode(_) => {}
        TermPattern::Variable(v) if v != object => {}
        _ => return None,
    }
    if !matches!(pattern.predicate, NamedNodePattern::NamedNode(_))
        || budget::active()
        || view::default_is_empty()
    {
        return None;
    }
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return None;
    }
    let (var, lit, op) = match (left, right) {
        (Expression::Variable(v), Expression::Literal(l)) => (v, l, forward),
        (Expression::Literal(l), Expression::Variable(v)) => (v, l, reverse),
        _ => return None,
    };
    if var != object || !matches!(lit.datatype(), xsd::INTEGER | xsd::DECIMAL) {
        return None;
    }
    // Keep inline integer pruning safe near zero and at integer boundaries.
    let threshold = numeric_cache_f64(lit)?;
    let lexical = lit.value();
    let digits = sig_digits(lexical);
    if digits > 15 || (threshold == 0.0 && digits != 0) {
        return None;
    }
    // XPath promotes the bound to float for xsd:float rows. Round directly
    // from the lexical to avoid double rounding.
    let float_threshold = f64::from(lexical.parse::<f32>().ok()?);
    #[cfg(test)]
    RANGE_SCANS.set(RANGE_SCANS.get() + 1);
    Some(ProjectedRange {
        pattern,
        variables,
        range: NumericRange {
            op,
            threshold,
            float_threshold,
            lexical,
        },
    })
}

#[derive(Clone, Copy)]
pub(crate) struct NumericRange<'a> {
    op: CmpOp,
    threshold: f64,
    float_threshold: f64,
    lexical: &'a str,
}

/// Private to one scan or worker. Only identical dictionary IDs can share
/// a verdict, even when two different decimals have the same cached double.
#[derive(Clone, Copy, Default)]
pub(super) struct RangeMemo {
    last: Id,
    passed: bool,
    skip_misses: bool,
}

impl RangeMemo {
    pub(super) fn for_scan(
        graph: &Graph,
        scan: &sparq_core::store::Scan<'_>,
        filter: Option<(usize, ScanCmp<'_>)>,
    ) -> Self {
        let rows = scan.rows.as_ref();
        let Some((pos, ScanCmp::Range(_))) = filter else {
            return Self::default();
        };
        // Avoid a dictionary sweep before emitting a selective result batch.
        if rows.len() < graph.dict().len() / 4 {
            return Self::default();
        }
        let col = scan.perm.order().iter().position(|&c| c == pos).unwrap();
        Self::for_column(graph, rows, col)
    }

    pub(super) fn for_column(graph: &Graph, rows: &[[Id; 3]], col: usize) -> Self {
        if rows.len() < 256 || dict::is_inline(rows[0][col]) {
            return Self::default();
        }
        // Sample adjacent IDs across the column. Long runs benefit from
        // the last verdict, but many different misses favour the graph's
        // memoized precision check. A sample alone never rules out a match.
        let misses = rows
            .chunks(rows.len().div_ceil(8))
            .flat_map(|part| part.windows(2).take(4))
            .filter(|pair| {
                pair[0][col] != pair[1][col] && graph.numeric_value(pair[0][col]).is_none()
            })
            .count();
        Self {
            skip_misses: misses >= 8 && !graph.has_high_precision_decimal(),
            ..Self::default()
        }
    }
}

impl NumericRange<'_> {
    #[inline(always)]
    pub(super) fn test_id(self, graph: &Graph, id: Id, memo: &mut RangeMemo) -> bool {
        let cached = graph.numeric_value(id);
        if let Some(x) = cached {
            // Rounding preserves order away from ties. Inline integers are
            // exact and never require a dictionary lookup.
            if (x != self.threshold && x != self.float_threshold) || dict::is_inline(id) {
                return self.op.numeric(self.threshold).test(x);
            }
        } else if memo.skip_misses {
            return false;
        }
        if id != memo.last {
            memo.last = id;
            memo.passed = self.recheck(graph, id, cached);
        }
        memo.passed
    }

    #[inline(never)]
    fn recheck(self, graph: &Graph, id: Id, cached: Option<f64>) -> bool {
        #[cfg(test)]
        RANGE_RECHECKS.set(RANGE_RECHECKS.get() + 1);
        let dict::TermParts::Lit {
            value,
            datatype,
            lang: None,
        } = graph.dict().term_parts(id)
        else {
            return false;
        };
        // A missing cache entry may still be a valid exact literal outside
        // the arithmetic tower. Compare its original digits just as for a tie.
        if sparq_core::exact_numeric_literal_valid(value, datatype) {
            return cmp_decimal_str(value, self.lexical).is_some_and(|ord| self.op.eval(ord));
        }
        let bound = if datatype == xsd::FLOAT.as_str() {
            self.float_threshold
        } else {
            self.threshold
        };
        cached.is_some_and(|x| self.op.numeric(bound).test(x))
    }
}

#[cfg(test)]
thread_local! {
    static GENERAL_FILTERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RANGE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RANGE_RECHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn comparison(e: &Expression) -> Option<(&Expression, &Expression, CmpOp, CmpOp)> {
    // (left, right, op-if-var-on-left, op-if-var-on-right)
    Some(match e {
        Expression::Greater(l, r) => (l, r, CmpOp::Gt, CmpOp::Lt),
        Expression::GreaterOrEqual(l, r) => (l, r, CmpOp::Ge, CmpOp::Le),
        Expression::Less(l, r) => (l, r, CmpOp::Lt, CmpOp::Gt),
        Expression::LessOrEqual(l, r) => (l, r, CmpOp::Le, CmpOp::Ge),
        Expression::Equal(l, r) => (l, r, CmpOp::Eq, CmpOp::Eq),
        _ => return None,
    })
}

/// Recognises a FILTER of the form `?v OP constant` (or the symmetric
/// `constant OP ?v`) over a numeric or temporal constant, returning the variable
/// and the comparison to push down.
///
/// (sq-lr2ii) A NUMERIC comparison is DECLINED (returns `None`) when the graph
/// holds an uncached valid exact numeric or an f64-inexact decimal
/// ([`Graph::has_high_precision_decimal`]): the f64 `numerics`
/// cache the scan probes could then decide `=`/`<`/`>`/`<=`/`>=` wrongly for that value (e.g.
/// `"1.000000000000000001"^^xsd:decimal` collapses onto the f64 `1.0`), so such comparisons
/// fall back to the exact general evaluator instead. Temporal pushdown is unaffected, and a
/// graph whose exact numerics are cache-safe keeps the numeric fast path.
pub(super) fn extract_sargable<'a>(graph: &Graph, e: &'a Expression) -> Option<(Variable, ScanCmp<'a>)> {
    #[cfg(test)]
    GENERAL_FILTERS.set(GENERAL_FILTERS.get() + 1);
    if budget::strict_numeric() { return None; }
    // (threshold, whether the float tier could round it) — see the decline below.
    fn lit_num(e: &Expression) -> Option<(f64, bool)> {
        match e {
            Expression::Literal(l) if is_numeric_dt(l) => {
                // sq-6b1lj: datatype-aware, verbatim-validated constant (`numeric_cache_f64`).
                // A datatype-ill-formed threshold (`"1.5"^^xsd:integer`) yields `None`, so
                // `extract_sargable` DECLINES the numeric fast path and the FILTER takes the
                // exact general comparison — which type-errors the ill-formed constant,
                // matching the reference semantics (a sargable f64 threshold would instead
                // compare against it, over-including).
                let v: f64 = numeric_cache_f64(l)?;
                // A threshold f64 can't represent precisely (> 15 significant digits —
                // large integers or high-precision decimals) makes the sargable f64 scan
                // unsafe; decline so the filter takes the exact general comparison path.
                if sig_digits(l.value()) > 15 {
                    return None;
                }
                // XPath compares an `xs:float` against a non-double operand in the FLOAT tier,
                // which the untyped f64 cache cannot reproduce (`"0.1"^^xsd:float = 0.1` is
                // true; their f64 images differ). A FLOAT constant is never pushed down (any
                // integer/decimal row would need f32 promotion); an integer/decimal constant
                // is unsafe only if it is not exactly an `f32`, and only against a float row.
                // A double constant promotes every row to double: the f64 compare is exact.
                let dt = l.datatype();
                if dt == xsd::FLOAT {
                    return None;
                }
                Some((v, dt != xsd::DOUBLE && f64::from(v as f32) != v))
            }
            _ => None,
        }
    }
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
    let (l, r, on_left, on_right) = comparison(e)?;
    for (var, konst, op) in [(l, r, on_left), (r, l, on_right)] {
        let Some(v) = var_of(var) else { continue };
        if let Some((c, float_tier_rounds)) = lit_num(konst) {
            // sq-lr2ii: decline the f64 numeric fast path when the graph holds an f64-inexact
            // decimal or an uncached exact numeric — the scan could miscompare or drop it. A numeric
            // constant is never also a temporal one, so declining here yields `None` for this
            // orientation; the exact general evaluator handles the residual FILTER correctly.
            // Likewise when a float row would compare against an `f32`-rounded constant.
            if !graph.has_high_precision_decimal() && !(float_tier_rounds && graph.has_float_literal()) {
                return Some((v, ScanCmp::Num(op.numeric(c))));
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
/// (applied normally afterwards).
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
    for (index, f) in filters.iter().enumerate() {
        #[cfg(all(test, feature = "value-join"))]
        SCAN_COMPARISONS.set(SCAN_COMPARISONS.get() + 1);
        if let Some((var, cmp)) = extract_sargable(graph, f) {
            if let Some((i, pos)) = patterns
                .iter()
                .enumerate()
                .find_map(|(i, tp)| pattern_var_pos(tp, &var).filter(|_| pat_filters[i].is_none()).map(|pos| (i, pos)))
            {
                pat_filters[i] = Some((pos, cmp));
                // Once every scan is filtered, later equalities stay residual.
                // Keep the original capacity checks under an active budget.
                free_slots -= 1;
                if cfg!(feature = "value-join") && free_slots == 0 && !budget::active() {
                    residual.extend_from_slice(&filters[index + 1..]);
                    break;
                }
                continue;
            }
        }
        residual.push(f.clone());
    }
    (pat_filters, residual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{count_with_budget, query_json_with_budget, query_with_budget, QueryBudget};

    fn check_range_rechecks(g: &Graph, bound: u32, expected: &[&str], checks: [usize; 3]) {
        let q = crate::PreparedQuery::parse(&format!(
            "SELECT ?missing ?s {{ ?s <urn:p> ?v FILTER(?v > {bound}) }}"
        ))
        .unwrap();
        RANGE_RECHECKS.set(0);
        let result = crate::query_prepared(g, &q).unwrap();
        assert_eq!(result.vars[0].as_str(), "missing");
        assert_eq!(result.vars[1].as_str(), "s");
        let mut subjects: Vec<_> = result
            .rows
            .iter()
            .map(|row| match row.as_slice() {
                [None, Some(Term::NamedNode(s))] => s.as_str(),
                other => panic!("unexpected subject {other:?}"),
            })
            .collect();
        subjects.sort_unstable();
        assert_eq!(subjects, expected);
        let select_checks = RANGE_RECHECKS.replace(0);

        assert_eq!(crate::count_prepared(g, &q).unwrap(), expected.len());
        let count_checks = RANGE_RECHECKS.replace(0);
        let json = crate::query_json_prepared(g, &q).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(doc["head"]["vars"], serde_json::json!(["missing", "s"]));
        let mut subjects: Vec<_> = doc["results"]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                assert!(row.get("missing").is_none());
                row["s"]["value"].as_str().unwrap()
            })
            .collect();
        subjects.sort_unstable();
        assert_eq!(subjects, expected);
        assert_eq!(
            [select_checks, count_checks, RANGE_RECHECKS.replace(0)],
            checks
        );
    }

    #[test]
    fn range_rechecks_repeated_boundary_once_per_object_id() {
        // Both decimal IDs have the same cached double. Only the neighbor passes.
        let mut ttl = String::from(
            "@prefix : <urn:> . :a :p 1.000000000000000001 . :b :p 1.000000000000000001 .",
        );
        for i in 0..128 {
            ttl.push_str(&format!(" :s{i} :p 1.00, 'unknown' ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for graph in [&g, &g.fork().into_compressed()] {
            check_range_rechecks(graph, 1, &["urn:a", "urn:b"], [3; 3]);
        }
    }

    #[test]
    fn range_rechecks_distinct_misses_only_when_needed() {
        // Even when misses are safe to skip, this cached decimal ties zero
        // through underflow and needs an exact check.
        let mut ttl = format!(
            "@prefix : <urn:> . :price :p 2.25 . :tiny :p 0.{}1 .",
            "0".repeat(330)
        );
        for i in 0..512 {
            ttl.push_str(&format!(" :s{i} :p 'pending-{i}' ."));
        }
        let mut g = Graph::load_str(&ttl, "turtle").unwrap();
        check_range_rechecks(&g, 0, &["urn:price", "urn:tiny"], [1; 3]);
        // A later uncached exact number must survive even after a safe scan.
        crate::update_in_place(
            &mut g,
            "INSERT DATA { <urn:large> <urn:p> 999999999999999999999999999999999999999999 . }",
        )
        .unwrap();
        check_range_rechecks(&g, 0, &["urn:large", "urn:price", "urn:tiny"], [514; 3]);

        // Only count samples this selective column. It still checks the tie.
        for i in 0..1024 {
            ttl.push_str(&format!(" :item{i} :other {i}.25 ."));
        }
        let narrow = Graph::load_str(&ttl, "turtle").unwrap();
        check_range_rechecks(&narrow, 0, &["urn:price", "urn:tiny"], [513, 1, 513]);
    }

    #[test]
    fn repeated_range_counts_with_unrelated_metadata() {
        let mut dict = dict::Dict::new();
        let discount = dict.intern_iri("urn:discount");
        let mut triples = Vec::new();
        for i in 0..1024 {
            let s = dict.intern_iri(&format!("urn:item{i}"));
            let value = if i % 2 == 0 {
                dict.intern_lit(&format!("pending-{i}"), xsd::STRING.as_str(), None)
            } else {
                dict.intern_lit(&format!("{i}.25"), xsd::DECIMAL.as_str(), None)
            };
            triples.push([s, discount, value]);
        }
        // The same mixed column should stay cheap as the catalogue grows.
        for name in ["description", "sku", "page"] {
            let p = dict.intern_iri(&format!("urn:{name}"));
            for i in 0..1024 {
                let s = triples[i][0];
                let value = dict.intern_iri(&format!("urn:{name}/{i}"));
                triples.push([s, p, value]);
            }
        }
        let mut g = Graph::from_parts(dict, triples);
        let q = crate::PreparedQuery::parse("SELECT ?s { ?s <urn:discount> ?v FILTER(?v > 0) }")
            .unwrap();
        RANGE_RECHECKS.set(0);
        let checks = [(); 3].map(|_| {
            assert_eq!(crate::count_prepared(&g, &q).unwrap(), 512);
            RANGE_RECHECKS.replace(0)
        });
        assert_eq!(checks, [0; 3]);
        crate::update_in_place(
            &mut g,
            "INSERT DATA { <urn:large> <urn:discount> 999999999999999999999999999999999999999999 . }",
        )
        .unwrap();
        assert_eq!(crate::count_prepared(&g, &q).unwrap(), 513);
    }

    fn check_plan(g: &Graph, query: &str, budget: &QueryBudget, expected: usize) {
        let q = format!("PREFIX : <urn:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> {query}");
        GENERAL_FILTERS.set(0);
        RANGE_SCANS.set(0);
        let result = query_with_budget(g, &q, budget).unwrap();
        assert_eq!(RANGE_SCANS.replace(0), expected, "SELECT {q}");
        assert_eq!(
            count_with_budget(g, &q, budget).unwrap(),
            result.len(),
            "{q}"
        );
        assert_eq!(RANGE_SCANS.replace(0), expected, "count {q}");
        let json = query_json_with_budget(g, &q, budget).unwrap();
        assert_eq!(RANGE_SCANS.replace(0), expected, "JSON {q}");
        assert_eq!(
            GENERAL_FILTERS.get() == 0,
            expected == 1,
            "general filter path {q}"
        );
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            json["results"]["bindings"].as_array().unwrap().len(),
            result.len(),
            "{q}"
        );
    }

    #[test]
    fn range_scan_only_at_unbudgeted_select_root() {
        let g = Graph::load_str(
            "@prefix : <urn:> . :a :p 1.000000000000000001 ; :listed true . :b :p 0.5 .",
            "turtle",
        )
        .unwrap();
        let unlimited = QueryBudget::unlimited();
        let plain = "SELECT ?s { ?s :p ?v FILTER(?v > 1) }";
        check_plan(&g, plain, &unlimited, 1);
        check_plan(
            &g,
            "SELECT ?v { :a :p ?v FILTER(0.1 <= ?v) }",
            &unlimited,
            1,
        );
        for budget in [
            QueryBudget {
                max_rows: Some(100),
                ..Default::default()
            },
            QueryBudget {
                max_bytes: Some(1024),
                ..Default::default()
            },
            QueryBudget {
                temporal_year_range: Some((1900, 2100)),
                ..Default::default()
            },
            QueryBudget {
                strict_numeric_capacity: true,
                ..Default::default()
            },
        ] {
            check_plan(&g, plain, &budget, 0);
        }
        for q in [
            "SELECT ?s { ?s :p ?v FILTER(?v = 1.25) }",
            "SELECT ?s { ?s :p ?v FILTER(?v > 0 && ?v < 2) }",
            "SELECT ?s { ?s :p ?v FILTER(?v > '1'^^xsd:double) }",
            "SELECT ?s { ?s :p ?v FILTER(?v > '1'^^xsd:float) }",
            "SELECT ?s { ?s :p ?v FILTER(?v > 1.000000000000000001) }",
            "SELECT ?s { ?s :p ?v FILTER(?s > 1) }",
            "SELECT ?v { ?v :p ?v FILTER(?v > 1) }",
            "SELECT ?p { :a ?p ?v FILTER(?v > 1) }",
            "SELECT ?s { ?s :p ?v FILTER(?v > 1) } LIMIT 1",
            "SELECT ?s { ?s :p ?v FILTER(?v > 1) } ORDER BY ?s",
            "SELECT DISTINCT ?s { ?s :p ?v FILTER(?v > 1) }",
            "SELECT (COUNT(*) AS ?n) { ?s :p ?v FILTER(?v > 1) }",
            "SELECT ?s { ?s :p ?v ; :listed true FILTER(?v > 1) }",
            "SELECT ?s { { ?s :p ?v FILTER(isNumeric(?v)) } FILTER(?v > 1) }",
            "SELECT ?s { { ?s :p ?v FILTER(?v > 1) } FILTER(?v < 2) }",
            "SELECT ?s { { ?s :p ?v FILTER(?v > 1) } BIND(xsd:decimal(?v) AS ?k) }",
            "SELECT ?s { { ?s :p ?v FILTER(?v > 1) } OPTIONAL { ?s :listed ?b } }",
            "SELECT ?s { { ?s :p ?v FILTER(?v > 1) } UNION { ?s :listed true } }",
            "SELECT ?s { { SELECT ?s { ?s :p ?v FILTER(?v > 1) } } }",
            "SELECT ?s { ?s :p ?v FILTER EXISTS { ?o :p ?v FILTER(?v > 1) } }",
            "SELECT ?s { ?s :p ?v FILTER NOT EXISTS { ?o :p ?v FILTER(?v > 1) } }",
        ] {
            check_plan(&g, q, &unlimited, 0);
        }
        let aliases = Graph::load_str(
            "@prefix : <urn:> . :a :price 0.99 ; :listed true ; :offer :q . :q :price 0.990 .",
            "turtle",
        )
        .unwrap();
        // With the captured variable visible, equal numeric values still
        // need the same RDF term to satisfy the correlated pattern.
        let visible = "SELECT ?s { ?s :listed true ; :price ?v
            FILTER EXISTS { :q :price ?v FILTER(?v < 1) } }";
        check_plan(&aliases, visible, &unlimited, 0);
        assert_eq!(
            crate::count(&aliases, &format!("PREFIX : <urn:> {visible}")).unwrap(),
            0
        );
        check_plan(
            &aliases,
            "SELECT ?s { ?s :price ?v FILTER EXISTS {
            ?s :listed true OPTIONAL { ?s :offer ?o { ?o :price ?v FILTER(?v < 1) } }
            FILTER(!BOUND(?o)) } }",
            &unlimited,
            0,
        );
        assert!(crate::ask(&g, "ASK { ?s <urn:p> ?v FILTER(?v > 1) }").unwrap());
        assert_eq!(RANGE_SCANS.get(), 0);
    }
}
