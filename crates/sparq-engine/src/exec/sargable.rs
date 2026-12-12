use super::*;

// ---- Sargable numeric filters (pushed into the scan) -------------------------

/// A numeric scan bound. Exact constants need a lexical recheck on possible
/// ties. Double constants promote every cached operand directly.
#[derive(Clone, Copy)]
pub(crate) struct NumCmp<'a> {
    op: CmpOp,
    threshold: f64,
    float_threshold: f64,
    exact: Option<&'a str>,
    // Each scan (or parallel partition) takes its own copy. Only a lexical
    // recheck replaces this entry, so distinct nonmatches don't evict it.
    last_id: Id,
    last_pass: bool,
}

impl<'a> NumCmp<'a> {
    fn new(op: CmpOp, literal: &'a Literal) -> Option<Self> {
        // Validate the raw lexical and datatype facets before using either image.
        let threshold = numeric_cache_f64(literal)?;
        let digits = sig_digits(literal.value());
        // Inline range pruning needs a reliable integer boundary, including at
        // zero. A float constant would require promoting every scanned operand.
        if !threshold.is_finite()
            || digits > 15
            || (threshold == 0.0 && digits != 0)
            || literal.datatype() == xsd::FLOAT
        {
            return None;
        }
        if literal.datatype() == xsd::DOUBLE {
            return Some(Self::double(op, threshold));
        }
        // XPath promotes an exact bound to float against xsd:float rows. Round
        // once from the lexical, avoiding double rounding through the f64 cache.
        let float_threshold = f64::from(literal.value().parse::<f32>().ok()?);
        Some(Self {
            float_threshold,
            exact: Some(literal.value()),
            ..Self::double(op, threshold)
        })
    }

    pub(crate) fn double(op: CmpOp, threshold: f64) -> Self {
        Self {
            op,
            threshold,
            float_threshold: threshold,
            exact: None,
            last_id: NO_ID,
            last_pass: false,
        }
    }

    #[inline]
    pub(crate) fn may_tie(&self, x: f64) -> bool {
        x == self.threshold || x == self.float_threshold
    }

    // Keep the cache probe in the scan loop even with link-time optimization.
    #[inline(always)]
    pub(super) fn test_id(&mut self, graph: &Graph, id: Id) -> bool {
        let cached = graph.numeric_value(id);
        if let Some(x) = cached {
            // Rounding is monotone. Only a tie at either precision can change
            // the verdict. Inline integers are exact and never float operands.
            if !self.may_tie(x) || dict::is_inline(id) || self.exact.is_none() {
                return self.test(x);
            }
        }
        if id == self.last_id {
            return self.last_pass;
        }
        self.last_pass = self.recheck(graph, id, cached);
        self.last_id = id;
        self.last_pass
    }

    #[inline]
    pub(crate) fn test(&self, x: f64) -> bool {
        match self.op {
            CmpOp::Gt => x > self.threshold,
            CmpOp::Ge => x >= self.threshold,
            CmpOp::Lt => x < self.threshold,
            CmpOp::Le => x <= self.threshold,
            CmpOp::Eq => x == self.threshold,
        }
    }

    // A cache miss can still be a valid integer or decimal beyond the bounded
    // arithmetic tower. Borrow its lexical just as for an f64 collision (sq-lr2ii).
    #[inline(never)]
    fn recheck(&self, graph: &Graph, id: Id, cached: Option<f64>) -> bool {
        #[cfg(test)]
        tests::RECHECKS.set(tests::RECHECKS.get() + 1);
        let dict::TermParts::Lit {
            value,
            datatype,
            lang: None,
        } = graph.dict().term_parts(id)
        else {
            return false;
        };
        // A cache miss can be an out-of-range temporal. check_temporal
        // records the sticky failure observed by the enclosing query.
        if cached.is_none() && budget::check_temporal(value, datatype).is_err() {
            return false;
        }
        let Some(bound) = self.exact else {
            // A signed i128::MIN mantissa fits Num even though its positive
            // magnitude overflows the cache parser. Promote only values that
            // the scalar arithmetic tower accepts.
            return Num::of_parts(value, datatype).is_some_and(|n| self.test(n.f64()));
        };
        if datatype == xsd::FLOAT.as_str() {
            return cached
                .and_then(|x| x.partial_cmp(&self.float_threshold))
                .is_some_and(|ord| self.op.eval(ord));
        }
        if sparq_core::exact_numeric_literal_valid(value, datatype) {
            return cmp_decimal_str(value, bound).is_some_and(|ord| self.op.eval(ord));
        }
        cached.is_some_and(|x| self.test(x))
    }
}

/// A comparison operator shared by numeric and temporal scan predicates.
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
    Num(NumCmp<'a>),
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
            ScanCmp::Num(c) => format!("{} {}", c.op.render(), c.threshold),
            ScanCmp::Temp(op, t, _) => format!("{} exact temporal {:?}", op.render(), t.timeline),
        }
    }

    /// Evaluates the pushed-down predicate against one scanned column id, through the
    /// numeric cache or exact borrowed temporal key; no term is materialised.
    #[inline]
    pub(super) fn test_id(&mut self, graph: &Graph, id: Id) -> bool {
        match self {
            ScanCmp::Num(c) => c.test_id(graph, id),
            ScanCmp::Temp(op, t, approx) => temporal_cmp_of_id(graph, id, *t, *approx).is_some_and(|o| op.eval(o)),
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
        ScanCmp::Temp(..) => return None,
    };
    let max = (dict::INLINE_BASE - 1) as i64;
    let t = cmp.threshold;
    let (lo, hi): (i64, i64) = match cmp.op {
        CmpOp::Gt => (t.floor() as i64 + 1, max),
        CmpOp::Ge => (t.ceil() as i64, max),
        CmpOp::Lt => (0, t.ceil() as i64 - 1),
        CmpOp::Le => (0, t.floor() as i64),
        CmpOp::Eq => {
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

/// Recognises a FILTER of the form `?v OP constant` (or the symmetric
/// `constant OP ?v`) over a numeric or temporal constant, returning the variable
/// and the comparison to push down.
///
/// Eligibility depends on the expression, captures and budget. Numeric precision
/// checks are local to the scanned IDs, so planning never walks the dictionary.
pub(super) fn extract_sargable<'a>(
    e: &'a Expression,
    local: Option<&LocalVocab>,
) -> Option<(Variable, ScanCmp<'a>)> {
    if budget::strict_numeric() {
        return None;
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
    for (var, konst, op) in [(l, r, on_left), (r, l, on_right)] {
        let (Expression::Variable(v), Expression::Literal(l)) = (var, konst) else {
            continue;
        };
        // EXISTS expressions resolve an outer binding before a same-named
        // inner column. The scan can only test the inner ID.
        if local.is_some_and(|local| local.correlation.contains_key(v)) {
            return None;
        }
        if let Some(cmp) = NumCmp::new(op, l) {
            return Some((v.clone(), ScanCmp::Num(cmp)));
        }
        if let Some(t) = temporal_of_lit(l) {
            let approx = Temporal::of_lit(l.value(), l.datatype().as_str());
            return Some((v.clone(), ScanCmp::Temp(op, t, approx)));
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

/// Top-level split for plan inspection and direct JSON scans without captures.
pub(crate) fn split_sargable<'a>(
    patterns: &[TriplePattern],
    filters: &'a [Expression],
) -> (Vec<Option<(usize, ScanCmp<'a>)>>, Vec<Expression>) {
    split_sargable_in_scope(patterns, filters, None)
}

/// Push eligible comparisons into the first available scan that binds their
/// variable. Keep captured variables and other residuals for the evaluator.
pub(super) fn split_sargable_in_scope<'a>(
    patterns: &[TriplePattern],
    filters: &'a [Expression],
    local: Option<&LocalVocab>,
) -> (Vec<Option<(usize, ScanCmp<'a>)>>, Vec<Expression>) {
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
        if let Some((var, cmp)) = extract_sargable(f, local) {
            // With year checks, probing a numeric column can itself fail.
            // Only test rows that would reach the comparison after matching.
            if matches!(cmp, ScanCmp::Num(_)) && budget::temporal_capacity_active() {
                let simple = matches!(patterns, [tp]
                    if !has_intra_triple_repeated_var(tp) && !needs_triple_decomposition(tp));
                if index != 0 || !simple || local.is_some_and(|l| !l.correlation.is_empty()) {
                    residual.extend_from_slice(&filters[index..]);
                    break;
                }
            }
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
        // A later comparison must not discard the only row that would
        // invoke a failing function in this residual FILTER.
        if !can_skip_expression(f) {
            residual.extend_from_slice(&filters[index..]);
            break;
        }
        residual.push(f.clone());
    }
    (pat_filters, residual)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        pub(super) static RECHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn count_groups_alternating_ambiguous_ids() {
        let query =
            crate::PreparedQuery::parse("SELECT ?s { ?s <urn:p> ?v FILTER(?v = 1.25) }").unwrap();
        for (other, expected) in [("1.250", 32), (r#""unknown""#, 16)] {
            let mut ttl = String::new();
            for i in 0..16 {
                ttl.push_str(&format!("<urn:a{i}> <urn:p> 1.25 . <urn:b{i}> <urn:p> {other} .\n"));
            }
            let graph = Graph::load_str(&ttl, "turtle").unwrap();
            for g in [&graph, &graph.fork().into_compressed()] {
                RECHECKS.set(0);
                assert_eq!(crate::count_prepared(g, &query).unwrap(), expected);
                assert_eq!(RECHECKS.get(), 2, "count: {other}");
            }
        }
    }

    #[test]
    fn scans_reuse_ambiguous_id_across_distinct_nonmatches() {
        let query = "SELECT ?s { ?s <urn:p> ?v FILTER(?v = 1.25) }";
        for (term, expected) in [("1.25", 16), ("<urn:iri>", 0), ("1.250000000000000001", 0)] {
            let mut ttl = String::new();
            for i in 0..16 {
                ttl.push_str(&format!("<urn:a{i}> <urn:p> {term} . <urn:b{i}> <urn:p> {i}.5 .\n"));
            }
            let graph = Graph::load_str(&ttl, "turtle").unwrap();
            RECHECKS.set(0);
            assert_eq!(crate::count(&graph, query).unwrap(), expected);
            assert_eq!(RECHECKS.get(), 1, "count: {term}");
            RECHECKS.set(0);
            assert_eq!(crate::query(&graph, query).unwrap().rows.len(), expected);
            assert_eq!(RECHECKS.get(), 1, "select: {term}");
            RECHECKS.set(0);
            let json: serde_json::Value =
                serde_json::from_str(&crate::query_json(&graph, query).unwrap()).unwrap();
            assert_eq!(json["results"]["bindings"].as_array().unwrap().len(), expected);
            assert_eq!(RECHECKS.get(), 1, "json: {term}");
        }
    }
}
