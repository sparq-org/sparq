//! (sq-7d3dj.30.7) Equality-FILTER → value-join unification, behind the
//! opt-in `value-join` cargo feature (OFF by default; when off none of this compiles
//! and the conjunctive path is byte-identical to before).
//!
//! 🤖 SPARQ agent. A conjunctive group whose triple patterns split into variable-
//! disjoint connected components, glued only by a `FILTER` equality between two
//! variables (`FILTER(?a = ?b)` — SP2Bench q05a/q12a's star-intersection shape), is
//! currently evaluated as the full cross product of the components with the `=`
//! re-evaluated per emitted row. This pass evaluates each component separately and
//! joins them with a HASH JOIN keyed on the equality instead, turning an
//! `O(|L| × |R|)` product into `O(|L| + |R| + |output|)` for the keyable rows.
//!
//! A residual `FILTER(?v = literal)` in a one- or two-pattern BGP can seed the indexes
//! ([`try_literal_seed`]). Each candidate id binds the same variable in every
//! pattern. The resulting bags are disjoint on that id, which is restored
//! before the original FILTER runs. No literal is substituted in the algebra.
//!
//! ## Why an id-keyed join would be WRONG, and what is done instead
//!
//! SPARQL `=` is VALUE equality, not term identity: `"01"^^xsd:integer =
//! "1.0"^^xsd:decimal` is TRUE with two different dictionary ids, comparing
//! incompatible types is a TYPE ERROR (the row is eliminated), and high-precision
//! `xsd:decimal`s that collapse to one `f64` must NOT be reported equal (the
//! sq-lr2ii class). The pass is sound by a two-layer construction:
//!
//! 1. **No false negatives** — each row's join key ([`JKey`], via [`key_of`]) is
//!    chosen so that whenever the engine's own evaluator ([`equal_expr`]) would
//!    return TRUE for a pair, the two keys are EQUAL. Per term class:
//!    IRIs / blank nodes / unknown-datatype / ill-formed literals can only be
//!    `=`-TRUE via term identity → keyed by dictionary id; numeric literals are
//!    `=`-TRUE only when their cached `f64` values agree (mirrors `eval_numeric`,
//!    which the evaluator's numeric fast path uses) → keyed by the canonicalised
//!    `f64` bits from the SAME `Graph::numeric_value` cache (`-0.0` folded into
//!    `+0.0`); `xsd:string` by string value; language-tagged literals by
//!    (lowercased tag, value); well-formed `xsd:boolean` by parsed value. Rows
//!    with no provable key — local-vocab ids, RDF 1.2 triple terms,
//!    value-comparable temporals (`xsd:dateTime`/`dateTimeStamp`/`date`, where
//!    different lexicals can denote one instant), and numeric-DATATYPE literals
//!    that missed the numeric cache (as of sq-6b1lj the cache acceptance ⟺
//!    `Num::of_literal`, so a miss is a genuinely ill-formed-for-datatype lexical
//!    the exact evaluator also type-errors — `Hard` defers to it) — fall into a
//!    [`JKey::Hard`]
//!    class that is paired by running the exact equality against every row
//!    of the other side (in the residual FILTER itself for a capped probe).
//! 2. **False positives are rechecked** — the pass NEVER consumes the FILTER: the
//!    original filter expressions (including the equality) are re-applied verbatim
//!    over the joined rows, so a key collision (e.g. two distinct high-precision
//!    decimals sharing an `f64`) is eliminated by the same `equal_expr` /
//!    `cmp_decimal_str` exact recheck that runs today — the sq-lr2ii decline
//!    machinery is inherited, not re-implemented.
//!
//! The candidate pair set is therefore a duplicate-free superset of the surviving
//! pairs and a subset of the full product, and the verbatim residual FILTER pass
//! reduces it to exactly today's multiset. (Row ORDER may differ from the
//! product-order path, as with any join reorder; SPARQL solution sequences are
//! unordered until `ORDER BY`.)
//!
//! ## Component join eligibility (everything else declines to the existing path)
//!
//! * The group is conjunctive (`is_conjunctive`) with ≥ 2 patterns and no RDF 1.2
//!   quoted-triple patterns.
//! * Every group FILTER is a TOTAL expression ([`expr_total`]): built only from
//!   variables/constants, the logical + comparison + arithmetic operators, `IN`,
//!   `IF`, `COALESCE`, `BOUND` and `sameTerm` — no function calls (`RAND`/`UUID`/
//!   `BNODE` are row-nondeterministic, custom functions and `EXISTS` can raise
//!   evaluation errors). Totality means a filter can neither hard-error nor
//!   observe evaluation order, which is what makes splitting the filter list
//!   across components (and re-ordering it around the join) result-invariant.
//! * At least one filter has a TOP-LEVEL conjunct `?a = ?b` (possibly inside a
//!   conjunction) whose variables are pattern variables of two DIFFERENT
//!   connected components. Top-level-conjunct position matters: a surviving row
//!   needs that conjunct to be TRUE (false and type-error both eliminate), which
//!   is exactly join semantics. An equality under `||` / `!` / `IF` is never used
//!   as a key.
//! * No query budget is armed (`budget::active()`), mirroring the vectorized
//!   seam's I3 rule: the budget's debit schedule is plan-shaped, so the safe
//!   answer is the verbatim plan. With the `zk` feature, an armed proof trace
//!   also declines (the recorded FILTER obligation set must cover the full
//!   product-side operand stream, exactly as `columnar_filter` I2 declines).
//!
//! Filters whose variables all live inside ONE component are pushed into that
//! component's evaluation (`eval_flat_conjunctive`, so sargable pushdown still
//! applies); every other filter — including the join equalities — stays residual
//! and runs verbatim after the joins.
//!
//! For ASK and unordered slices over two binary-plan components, the smaller
//! seed drives the existing capped block chain. Small probe blocks scan the
//! build rows until enough probes justify a reusable index.
//! Every pair, including those with unkeyable terms, must pass the original
//! residual expressions before it can satisfy the cap. Exhausting the
//! disjoint seed blocks therefore gives the complete bag on a short return.

use super::*;
use std::cell::Cell;

thread_local! {
    /// Test-only kill switch: `true` forces both optimizations to decline, so
    /// a differential test can evaluate the SAME query through the verbatim path on
    /// the same build.
    static DISABLED: Cell<bool> = const { Cell::new(false) };
    /// Count of times the pass FIRED (committed to the value-join plan) on this
    /// thread — the anti-vacuity witness for tests: eligible shapes must increment
    /// it, decline shapes must not.
    static FIRED: Cell<u64> = const { Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    static CAPPED_PAIRS: Cell<usize> = const { Cell::new(0) };
    static PROBE_ROWS: Cell<usize> = const { Cell::new(0) };
    static CAPPED_BUILDS: Cell<usize> = const { Cell::new(0) };
    static INDEX_BUILDS: Cell<usize> = const { Cell::new(0) };
    static SCANS: std::cell::RefCell<Option<Vec<IdPattern>>> = const { std::cell::RefCell::new(None) };
    static PEAK_ROWS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(super) fn observe_scan(pattern: IdPattern) {
    SCANS.with_borrow_mut(|scans| {
        if let Some(scans) = scans {
            scans.push(pattern);
        }
    });
}

#[cfg(test)]
pub(super) fn observe_intermediate(rows: usize) {
    PEAK_ROWS.set(PEAK_ROWS.get().max(rows));
}

#[cfg(test)]
fn set_disabled(v: bool) {
    DISABLED.with(|d| d.set(v));
}

#[cfg(test)]
fn fired() -> u64 {
    FIRED.with(|f| f.get())
}

/// Both plans can change the row stream seen by a filter, budget or proof trace.
fn eligible(patterns: &[TriplePattern], filters: &[Expression]) -> bool {
    #[cfg(feature = "zk")]
    if crate::zk::enabled() {
        return false;
    }
    !DISABLED.with(Cell::get)
        && !budget::active()
        && !patterns.iter().any(has_quoted_triple_term)
        && filters.iter().all(expr_total)
}

#[derive(Default)]
pub(crate) struct Component {
    pub(crate) patterns: Vec<TriplePattern>,
    pub(crate) filters: Vec<Expression>,
}

pub(crate) struct ComponentJoin {
    pub(crate) components: Vec<Component>,
    pub(crate) residual: Vec<Expression>,
    comp_of_pattern: Vec<usize>,
    var_comp: FxHashMap<Variable, usize>,
    edges: Vec<(Variable, Variable)>,
}

impl ComponentJoin {
    /// Replay the capped driver's seed choice without scanning. The probe
    /// comes first and reuses its scan. Only the build can use a literal seed.
    pub(crate) fn scan_order(
        &self,
        graph: &Graph,
        patterns: &[TriplePattern],
        capped: bool,
    ) -> Result<Vec<(&Component, bool)>, String> {
        let mut order: Vec<_> = self.components.iter().map(|c| (c, false)).collect();
        if capped {
            let seed = goo_seed(&prepare_bgp(graph, patterns)?);
            order.swap(0, self.comp_of_pattern[seed]);
            order[0].1 = true;
        }
        Ok(order)
    }
}

/// A filter is local only if it reads at least one variable and all its
/// variables belong to the same component.
fn filter_component(f: &Expression, var_comp: &FxHashMap<Variable, usize>) -> Option<usize> {
    let mut vars = FxHashSet::default();
    expr_vars(f, &mut vars);
    let mut vars = vars.iter();
    let &ci = var_comp.get(vars.next()?)?;
    vars.all(|v| var_comp.get(v) == Some(&ci)).then_some(ci)
}

/// Partition before looking for literal seeds. An equality inside a filter
/// spanning components stays residual, even if one conjunct is local.
pub(crate) fn component_join_plan(
    patterns: &[TriplePattern],
    filters: &[Expression],
    usage: Option<CapUse>,
) -> Option<ComponentJoin> {
    if !matches!(usage, None | Some(CapUse::Slice))
        || patterns.len() < 2
        || filters.is_empty()
        || !eligible(patterns, filters)
    {
        return None;
    }

    // Connected components of the pattern set (patterns sharing a variable join
    // anyway; only DISCONNECTED components cross-product today).
    let (comp_of_pattern, n_comps) = pattern_components(patterns, |_| false);
    // Only a final slice may stop inside a block. Another component
    // or an enclosing join could still eliminate or multiply the rows.
    if n_comps < 2 || (usage.is_some() && n_comps != 2) {
        return None;
    }
    let mut var_comp: FxHashMap<Variable, usize> = FxHashMap::default();
    for (i, tp) in patterns.iter().enumerate() {
        for v in collect_vars(std::slice::from_ref(tp)) {
            var_comp.insert(v, comp_of_pattern[i]);
        }
    }

    // Join edges: top-level `?a = ?b` conjuncts whose variables are pattern
    // variables of two different components.
    let mut edges: Vec<(Variable, Variable)> = Vec::new();
    for f in filters {
        for c in top_conjuncts(f) {
            if let Some((a, b)) = as_var_eq(c) {
                match (var_comp.get(a), var_comp.get(b)) {
                    (Some(ca), Some(cb)) if ca != cb => edges.push((a.clone(), b.clone())),
                    _ => {}
                }
            }
        }
    }
    if edges.is_empty() {
        return None;
    }

    // Split the filters: a filter whose variables all live in one component is
    // evaluated WITH that component (sargable pushdown included); everything else —
    // the join equalities, cross-component filters, variable-free filters and
    // filters over variables bound nowhere — stays residual. Totality (checked
    // above) makes this split order-invariant.
    let mut components: Vec<_> = (0..n_comps).map(|_| Component::default()).collect();
    for (tp, &ci) in patterns.iter().zip(&comp_of_pattern) {
        components[ci].patterns.push(tp.clone());
    }
    let mut residual: Vec<Expression> = Vec::new();
    for f in filters {
        match filter_component(f, &var_comp) {
            Some(ci) => components[ci].filters.push(f.clone()),
            None => residual.push(f.clone()),
        }
    }

    Some(ComponentJoin {
        components,
        comp_of_pattern,
        residual,
        var_comp,
        edges,
    })
}

/// A final slice can reuse the capped driver's already filtered seed scan.
pub(super) struct CappedProbe<'a> {
    pub(super) cap: usize,
    pub(super) usage: CapUse,
    pub(super) seed: usize,
    pub(super) prepared: &'a [Prepared],
    pub(super) rows: &'a Bindings,
}

/// Probe a two-component value join in blocks. Only matches that pass
/// every residual filter count toward the cap.
pub(super) fn try_capped_component_join(
    graph: &Graph,
    local: &LocalVocab,
    patterns: &[TriplePattern],
    filters: &[Expression],
    CappedProbe {
        cap,
        usage,
        seed,
        prepared,
        rows,
    }: CappedProbe<'_>,
) -> Result<Option<Bindings>, String> {
    // Captured variables can override a row's key during FILTER evaluation.
    if !local.correlation.is_empty() {
        return Ok(None);
    }
    let Some(ComponentJoin {
        mut components,
        comp_of_pattern,
        residual,
        var_comp,
        edges,
    }) = component_join_plan(patterns, filters, Some(usage))
    else {
        return Ok(None);
    };
    FIRED.with(|f| f.set(f.get() + 1));

    let probe = comp_of_pattern[seed];
    let mut build = std::mem::take(&mut components[1 - probe]);
    let (a, b) = &edges[0];
    let (lv, rv) = if var_comp[a] == probe { (a, b) } else { (b, a) };
    // Component-local joins and filters may still empty every block.
    // Materialize the rows on first use and let the index borrow them.
    let right = std::cell::OnceCell::new();
    let mut capped_build = None;
    let component = &components[probe];
    let mut chain = CappedChain::new(graph, &component.patterns, &component.filters)?;
    // A group can combine a probe-only condition and the equality in
    // one FILTER. Check mandatory probe conjuncts before the lazy build.
    // The seed scan already ran, so these must stay block residuals.
    let conjuncts = residual
        .iter()
        .filter(|f| matches!(f, Expression::And(..)))
        .flat_map(top_conjuncts);
    chain.residual.extend(
        conjuncts
            .filter(|c| filter_component(c, &var_comp) == Some(probe))
            .cloned(),
    );
    let result = eval_capped_blocks(graph, local, chain, rows, cap, |block, remaining| {
        let right = right.get_or_init(|| {
            #[cfg(test)]
            CAPPED_BUILDS.set(CAPPED_BUILDS.get() + 1);
            // Only restrict a shared scan when no later block can need a
            // different key. Keep component filters on their usual plan.
            if rows.rows.len() <= CAPPED_SEED_BLOCK
                && build.filters.is_empty()
                && build.patterns.len() == 1
            {
                let i = comp_of_pattern
                    .iter()
                    .position(|&c| c != probe)
                    .expect("build pattern");
                let pattern = &prepared[i];
                let probes = block.rows.len();
                if probes <= pattern.est && probes <= CAPPED_SEED_BLOCK {
                    return Ok(scan_for_probes(graph, pattern, rv, &block, lv));
                }
            }
            eval_flat_conjunctive(
                graph,
                local,
                &build.patterns,
                std::mem::take(&mut build.filters),
            )
        });
        let right = right.as_ref().map_err(Clone::clone)?;
        #[cfg(test)]
        observe_intermediate(right.rows.len());
        if right.rows.is_empty() {
            return Ok(ControlFlow::Break(()));
        }
        let build = capped_build.get_or_insert_with(|| CappedBuild {
            right,
            col: right.col(rv).expect("build key"),
            index: None,
        });
        build
            .probe_capped(graph, local, block, lv, &residual, remaining)
            .map(ControlFlow::Continue)
    })?;
    // Blocks eliminated before probing still need both headers.
    Ok(Some(if result.rows.is_empty() {
        Bindings::unsorted(collect_vars(patterns), vec![])
    } else {
        result
    }))
}

/// The value-join attempt over a flattened conjunctive group. `Ok(None)` = declined
/// (the caller runs the verbatim path); `Ok(Some(b))` = the complete, filtered result
/// of the group (residual filters already applied). See the module docs for the
/// eligibility conditions and the soundness argument.
pub(super) fn try_eq_component_join(
    graph: &Graph,
    local: &mut LocalVocab,
    patterns: &[TriplePattern],
    filters: &[Expression],
) -> Result<Option<Bindings>, String> {
    let Some(ComponentJoin {
        components,
        residual,
        var_comp,
        edges,
        ..
    }) = component_join_plan(patterns, filters, None)
    else {
        return Ok(None);
    };
    FIRED.with(|f| f.set(f.get() + 1));

    let n_comps = components.len();
    let mut clusters: Vec<Option<Bindings>> = Vec::with_capacity(n_comps);
    for component in components {
        clusters.push(Some(eval_flat_conjunctive(
            graph,
            local,
            &component.patterns,
            component.filters,
        )?));
    }

    // Merge clusters along the equality edges (each merge is one value join). An
    // edge whose endpoints already share a cluster stays a residual recheck only.
    let mut cluster_of_comp: Vec<usize> = (0..n_comps).collect();
    loop {
        let mut merged = false;
        for (a, b) in &edges {
            let ca = cluster_of_comp[var_comp[a]];
            let cb = cluster_of_comp[var_comp[b]];
            if ca == cb {
                continue;
            }
            let left = clusters[ca].take().expect("live cluster");
            let right = clusters[cb].take().expect("live cluster");
            clusters[ca] = Some(value_join(graph, local, left, a, right, b)?);
            for c in cluster_of_comp.iter_mut() {
                if *c == cb {
                    *c = ca;
                }
            }
            merged = true;
            break;
        }
        if !merged {
            break;
        }
    }

    // Any clusters still unconnected cross-product exactly as today (join of
    // variable-disjoint relations), then the residual filters run verbatim — the
    // join equalities among them are the exact recheck that kills key collisions.
    let mut live = clusters.into_iter().flatten();
    let mut b = live.next().expect("at least one cluster");
    for next in live {
        b = join_bindings(b, next);
    }
    for f in &residual {
        apply_filter(graph, local, &mut b, f)?;
    }
    Ok(Some(b))
}

/// TOTAL filter expressions: evaluation can neither return a hard `Err` nor observe
/// per-row evaluation order/count. Structurally: variables, constants, the logical /
/// comparison / equality / arithmetic operators, `IN`, `IF`, `COALESCE`, `BOUND` and
/// `sameTerm` — whose `eval_expr` arms only propagate errors from sub-expressions
/// (leaves never fail). `FunctionCall` is excluded wholesale (`RAND`/`UUID`/
/// `STRUUID`/`BNODE` are row-nondeterministic, custom functions may error), as is
/// `EXISTS` (re-enters pattern evaluation; also never reaches here — `is_conjunctive`
/// already rejects it).
fn expr_total(e: &Expression) -> bool {
    use Expression::*;
    match e {
        NamedNode(_) | Literal(_) | Variable(_) | Bound(_) => true,
        And(a, b) | Or(a, b) | Equal(a, b) | SameTerm(a, b) | Greater(a, b)
        | GreaterOrEqual(a, b) | Less(a, b) | LessOrEqual(a, b) | Add(a, b)
        | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => expr_total(a) && expr_total(b),
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => expr_total(a),
        In(a, list) => expr_total(a) && list.iter().all(expr_total),
        If(c, t, f) => expr_total(c) && expr_total(t) && expr_total(f),
        Coalesce(list) => list.iter().all(expr_total),
        FunctionCall(..) | Exists(_) => false,
    }
}

/// Flattens a top-level `&&` tree into its conjuncts (left-to-right); a non-`And`
/// expression is a single conjunct. A surviving FILTER row needs EVERY conjunct
/// TRUE (false and type-error both eliminate), which is what licenses treating one
/// equality conjunct as a join key.
fn top_conjuncts(e: &Expression) -> Vec<&Expression> {
    match e {
        Expression::And(a, b) => {
            let mut v = top_conjuncts(a);
            v.extend(top_conjuncts(b));
            v
        }
        other => vec![other],
    }
}

/// `Some((a, b))` iff `e` is exactly `?a = ?b` for two distinct variables.
fn as_var_eq(e: &Expression) -> Option<(&Variable, &Variable)> {
    if let Expression::Equal(x, y) = e {
        if let (Expression::Variable(a), Expression::Variable(b)) = (x.as_ref(), y.as_ref()) {
            if a != b {
                return Some((a, b));
            }
        }
    }
    None
}

/// Collects every variable an expression reads (including `BOUND`). Only called on
/// [`expr_total`] shapes, so `EXISTS` / `FunctionCall` are unreachable — handled
/// conservatively anyway (their variables are collected, keeping the ⊆-component
/// check safe if the whitelist ever widens).
fn expr_vars(e: &Expression, out: &mut FxHashSet<Variable>) {
    use Expression::*;
    match e {
        Variable(v) | Bound(v) => {
            out.insert(v.clone());
        }
        NamedNode(_) | Literal(_) => {}
        And(a, b) | Or(a, b) | Equal(a, b) | SameTerm(a, b) | Greater(a, b)
        | GreaterOrEqual(a, b) | Less(a, b) | LessOrEqual(a, b) | Add(a, b)
        | Subtract(a, b) | Multiply(a, b) | Divide(a, b) => {
            expr_vars(a, out);
            expr_vars(b, out);
        }
        UnaryPlus(a) | UnaryMinus(a) | Not(a) => expr_vars(a, out),
        In(a, list) => {
            expr_vars(a, out);
            for x in list {
                expr_vars(x, out);
            }
        }
        If(c, t, f) => {
            expr_vars(c, out);
            expr_vars(t, out);
            expr_vars(f, out);
        }
        Coalesce(list) | FunctionCall(_, list) => {
            for x in list {
                expr_vars(x, out);
            }
        }
        Exists(p) => {
            let mut vs = FxHashSet::default();
            collect_pattern_vars(p, &mut vs);
            out.extend(vs);
        }
    }
}

/// A row's join key. The load-bearing property (module docs): whenever the engine's
/// evaluator would return TRUE for `=` on a pair of bound terms, their keys are
/// EQUAL — so keyed hashing never loses a pair, and the residual FILTER recheck
/// removes any collision the coarser key admits.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum JKey {
    /// No provable key: pair via the exact evaluator against every opposite row.
    Hard,
    /// Term identity is the only TRUE route (IRI, blank node, unknown/ill-formed
    /// literal classes): the dictionary id.
    Term(Id),
    /// Numeric literal: canonicalised bits of the SAME `f64` the evaluator's
    /// numeric fast path compares (`Graph::numeric_value`; `-0.0` folded to `+0.0`).
    Num(u64),
    /// `xsd:string` (plain literals included — RDF 1.1 gives them this datatype):
    /// the string VALUE, robust to any dictionary-level spelling split.
    Str(String),
    /// Language-tagged literal: (lowercased tag, value) — tags compare
    /// case-insensitively.
    LangLit(String, String),
    /// Well-formed `xsd:boolean` VALUE (`"1"` and `"true"` are `=`-equal).
    Bool(bool),
}

/// `is_numeric_dt` by datatype-IRI string (the dict's `term_parts` hands out the
/// datatype without materialising a `Literal`): the numeric-datatype family whose
/// `=` is decided by VALUE, exactly the set `lit_kind` sends to `Num::of_literal`.
fn is_numeric_datatype(dt: &str) -> bool {
    sparq_core::is_integer_datatype(dt)
        || dt == xsd::DECIMAL.as_str()
        || dt == xsd::DOUBLE.as_str()
        || dt == xsd::FLOAT.as_str()
}

/// Classifies one bound id into its [`JKey`]. Mirrors the evaluator's dispatch
/// order in `equal_expr`: the numeric-cache route first (`eval_numeric` reads the
/// same cache), then the temporal cache (value-comparable ⇒ `Hard`), then the term
/// classes. Local-vocab ids (query-computed terms) are `Hard` — the local vocab is
/// not consulted here, and BGP rows never contain them anyway.
fn key_of(graph: &Graph, id: Id) -> JKey {
    if id == NO_ID || is_local(id) {
        return JKey::Hard;
    }
    if let Some(v) = graph.numeric_value(id) {
        // An `xsd:float` is `=`-equal to every integer/decimal that ROUNDS to it in the float
        // tier (`"0.1"^^xsd:float = 0.1`), whose cached f64 differs from the float's, so no
        // f64-bits key covers it: pair it through the exact evaluator.
        if !dict::is_inline(id)
            && matches!(graph.dict().term_parts(id), dict::TermParts::Lit { datatype, .. } if datatype == xsd::FLOAT.as_str())
        {
            return JKey::Hard;
        }
        return numeric_key(v);
    }
    if graph.temporal_value(id).is_some() {
        return JKey::Hard;
    }
    // Inline-integer ids never reach here (`numeric_value` is total for them).
    match graph.dict().term_parts(id) {
        dict::TermParts::Iri { .. } | dict::TermParts::Blank(_) => JKey::Term(id),
        dict::TermParts::Triple(_) => JKey::Hard,
        dict::TermParts::Lit { value, datatype, lang } => {
            literal_key(id, value, datatype, lang.map(|tag| dict::split_lang_dir(tag).0))
        }
    }
}

fn numeric_key(value: f64) -> JKey {
    JKey::Num(if value == 0.0 { 0 } else { value.to_bits() })
}

/// Shared by stored and constant literals after numeric and temporal handling.
/// The evaluator compares the language tag independently of the base direction.
fn literal_key(id: Id, value: &str, datatype: &str, lang: Option<&str>) -> JKey {
    if let Some(tag) = lang {
        return JKey::LangLit(tag.to_ascii_lowercase(), value.to_string());
    }
    if datatype == xsd::STRING.as_str() {
        return JKey::Str(value.to_string());
    }
    if datatype == xsd::BOOLEAN.as_str() {
        return match value {
            "true" | "1" => JKey::Bool(true),
            "false" | "0" => JKey::Bool(false),
            _ => JKey::Term(id),
        };
    }
    // Numeric cache misses include invalid lexicals, NaN and representation
    // limits. Leave those to the exact evaluator, even for identical terms.
    if is_numeric_datatype(datatype) {
        return JKey::Hard;
    }
    // Only term identity can make the remaining datatypes compare equal.
    JKey::Term(id)
}

/// A literal can have a value key even if its own spelling is absent from the
/// graph. In particular, an absent decimal can match an inline integer.
fn constant_key(id: Id, lit: &Literal) -> JKey {
    let dt = lit.datatype();
    if dt == xsd::FLOAT || dt == xsd::DATE || dt == xsd::DATE_TIME || dt == xsd::DATE_TIME_STAMP {
        return JKey::Hard;
    }
    if let Some(v) = sparq_core::numeric_cache_value(lit.value(), dt.as_str()) {
        return numeric_key(v);
    }
    literal_key(id, lit.value(), dt.as_str(), lit.language())
}

fn as_literal_eq(expr: &Expression) -> Option<(&Variable, &Literal)> {
    use Expression::*;
    let Equal(a, b) = expr else { return None };
    match (a.as_ref(), b.as_ref()) {
        (Variable(v), Literal(l)) | (Literal(l), Variable(v)) => Some((v, l)),
        _ => None,
    }
}

/// A direct lookup is cheap enough to replay in EXPLAIN. Enumerating distinct
/// objects is execution work, so defer it until the group actually runs.
pub(crate) struct LiteralSeed<'a> {
    pub(crate) var: &'a Variable,
    ids: SmallVec<[Id; 8]>,
    runs: Option<(IdPattern, JKey)>,
}

impl LiteralSeed<'_> {
    pub(crate) fn direct_ids(&self) -> Option<&[Id]> {
        self.runs.is_none().then_some(&self.ids)
    }

    pub(crate) fn describe(&self, graph: &Graph, label: &mut String) {
        use std::fmt::Write;
        let var = self.var;
        if self.runs.is_some() {
            let _ = write!(
                label,
                " [fallback plan (literal seed {var} requires runtime enumeration)]"
            );
        } else {
            self.describe_probes(graph, label);
        }
    }

    pub(super) fn describe_probes(&self, graph: &Graph, label: &mut String) {
        use std::fmt::Write;
        let var = self.var;
        if self.ids.is_empty() && self.runs.is_some() {
            let _ = write!(
                label,
                " [literal seed {var} enumerated objects (no candidate probes)]"
            );
        } else if self.ids.is_empty() {
            let _ = write!(
                label,
                " [literal seed {var} has no candidates (no scans run)]"
            );
        } else {
            for &id in &self.ids {
                let term = graph.dict().term(id);
                let _ = write!(label, " [literal seed {var} = {term} (ID {id})]");
            }
        }
    }
}

pub(crate) fn literal_seed_plan<'a>(
    graph: &Graph,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    residual: &'a [Expression],
) -> Result<Option<LiteralSeed<'a>>, String> {
    // With multiple joins, changing their order can introduce a many-to-many
    // intermediate even for one matching ID.
    if patterns.len() > 2 || residual.is_empty() || view::default_is_empty() {
        return Ok(None);
    }
    // Estimates precede range pruning. Even a direct lookup can displace
    // a much smaller filtered scan on the other side of a join.
    if pat_filters.iter().any(Option::is_some) {
        return Ok(None);
    }
    let Some((var, lit)) = residual
        .iter()
        .flat_map(top_conjuncts)
        .find_map(as_literal_eq)
    else {
        return Ok(None);
    };
    if !eligible(patterns, residual)
        || !patterns
            .iter()
            .any(|tp| matches!(&tp.object, TermPattern::Variable(v) if v == var))
    {
        return Ok(None);
    }
    let mut plan = LiteralSeed {
        var,
        ids: SmallVec::new(),
        runs: None,
    };
    let dt = lit.datatype();
    let id = graph
        .dict()
        .lookup_lit(lit.value(), dt.as_str(), lit.language());
    match constant_key(id, lit) {
        JKey::Hard => return Ok(None),
        // Plain and explicit xsd:string share a dictionary representation.
        JKey::Term(_) | JKey::Str(_) => plan.ids.push(id),
        JKey::Bool(b) => {
            for value in if b { ["true", "1"] } else { ["false", "0"] } {
                plan.ids
                    .push(graph.dict().lookup_lit(value, dt.as_str(), None));
            }
        }
        key @ (JKey::Num(_) | JKey::LangLit(..)) => {
            // Never walk all object runs ahead of a range-pruned scan, or
            // enumerate a wide relation that could be reached via a bind join.
            let prepared = prepare_bgp(graph, patterns)?;
            let i = goo_seed(&prepared);
            let anchor = &prepared[i];
            if anchor.unsatisfiable || anchor.pos_vars[2].as_ref() != Some(var) {
                return Ok(None);
            }
            plan.runs = Some((anchor.id_pat, key));
        }
    }
    plan.ids.retain(|id| *id != NO_ID);
    Ok(Some(plan))
}

/// Seed one mandatory equality in the binary plan. All residual filters,
/// including the equality itself, still run in `eval_flat_conjunctive`.
pub(super) fn try_literal_seed(
    graph: &Graph,
    local: &LocalVocab,
    patterns: &[TriplePattern],
    pat_filters: &[Option<(usize, ScanCmp)>],
    residual: &[Expression],
) -> Result<Option<Bindings>, String> {
    if !local.correlation.is_empty() {
        return Ok(None);
    }
    let Some(mut plan) = literal_seed_plan(graph, patterns, pat_filters, residual)? else {
        return Ok(None);
    };
    if let Some((anchor, key)) = &plan.runs {
        let mut groups = GroupStream::new(graph, anchor, 2);
        while let Some((id, _)) = groups.next() {
            let candidate = key_of(graph, id);
            if candidate == *key || candidate == JKey::Hard {
                // Bound repeated probes without truncating a value bucket.
                if plan.ids.len() == plan.ids.inline_size() {
                    return Ok(None);
                }
                plan.ids.push(id);
            }
        }
    }

    FIRED.with(|f| f.set(f.get() + 1));
    let var = plan.var;
    let empty = || Bindings::unsorted(collect_vars(patterns), vec![]);
    let mut result: Option<Bindings> = None;
    for &id in &plan.ids {
        // Every candidate is a resolved ID. An absent pattern constant rules
        // out the whole group before any probe, including the other aliases.
        let Some(mut part) =
            eval_flat_binary::<false>(graph, patterns, pat_filters, &[(var, id)], None, None)?
        else {
            return Ok(Some(empty()));
        };
        if part.rows.is_empty() {
            continue;
        }
        // A seed removes the column from every scan. Restore the stored id,
        // preserving its lexical form and datatype for projection and recheck.
        part.vars.push(var.clone());
        for row in &mut part.rows {
            row.push(id);
        }
        result = Some(match result {
            None => part,
            Some(mut prev) if prev.vars == part.vars => {
                prev.sorted_by = None;
                prev.rows.append(&mut part.rows);
                prev
            }
            // Cardinality estimates can choose different layouts for each id.
            Some(prev) => union_bindings(prev, part),
        });
    }
    if trace::enabled() {
        trace::literal_seed(graph, &plan);
    }
    Ok(Some(result.unwrap_or_else(empty)))
}

/// Compare the work saved by indexing with the cost of owning and hashing
/// keys. A comparison reads the key kind and scalar or length, then can
/// stop at the first differing word. Hashing must read the whole payload.
/// Count every build row as distinct and retain the locality charge of one
/// word per doubling of the table. Ties and hard pairs favour scanning.
fn worth_indexing(graph: &Graph, left: &[Row], lc: usize, right: &[Row], rc: usize) -> bool {
    const WORD: usize = size_of::<usize>();
    let levels = (usize::BITS - right.len().leading_zeros()) as usize;
    let entry = size_of::<(JKey, &Row)>() + levels * WORD;
    // Even the most expensive comparison cannot pay for the fixed entry.
    if right.len() <= 1 || left.len().saturating_mul(3 * WORD) <= entry {
        return false;
    }

    let payload = |id| {
        // Measure stored strings without allocating a temporary owned key.
        if id != NO_ID && !is_local(id) && !dict::is_inline(id) {
            if let dict::TermParts::Lit {
                value,
                datatype,
                lang,
            } = graph.dict().term_parts(id)
            {
                if let Some(tag) = lang {
                    return Some(value.len() + dict::split_lang_dir(tag).0.len());
                }
                if datatype == xsd::STRING.as_str() {
                    return Some(value.len());
                }
            }
        }
        (key_of(graph, id) != JKey::Hard).then_some(0)
    };
    let mut probes = 0usize;
    let mut index_cost = right.len().saturating_mul(entry);
    for bytes in left.iter().filter_map(|row| payload(row[lc])) {
        probes += 1;
        index_cost = index_cost.saturating_add(2 * WORD + bytes);
    }
    let mut per_scan = 0usize;
    for bytes in right.iter().filter_map(|row| payload(row[rc])) {
        per_scan = per_scan.saturating_add(2 * WORD + bytes.min(WORD));
        index_cost = index_cost.saturating_add(bytes);
    }
    probes.saturating_mul(per_scan) > index_cost
}

/// An unkeyable build value always needs the exact residual check.
fn candidate_key(graph: &Graph, id: Id, matches: impl FnOnce(&JKey) -> bool) -> bool {
    let key = key_of(graph, id);
    key == JKey::Hard || matches(&key)
}

/// For a single bounded block, hash the probe keys before retaining any
/// catalog rows. Only membership is deduplicated, never the probe rows.
/// A hard key on either side must reach the exact residual checks.
fn scan_for_probes(
    graph: &Graph,
    pattern: &Prepared,
    rv: &Variable,
    block: &Bindings,
    lv: &Variable,
) -> Bindings {
    let col = pattern.var_pos(rv).expect("build key");
    let lc = block.col(lv).expect("probe key");
    let keys: FxHashSet<_> = block
        .rows
        .iter()
        .map(|row| key_of(graph, row[lc]))
        .collect();
    let all = keys.contains(&JKey::Hard);
    let accepts = |spo: [Id; 3]| all || candidate_key(graph, spo[col], |key| keys.contains(key));
    scan_to_bindings_from(
        (graph, graph.store(), accepts),
        &pattern.id_pat,
        &pattern.pos_vars,
        None,
        None,
        None,
        #[cfg(feature = "semijoin-bitmap")]
        None,
    )
}

/// Materialize the build rows once, but only index them for repeated lookups.
struct CappedBuild<'a> {
    right: &'a Bindings,
    col: usize,
    index: Option<CappedValueIndex<'a>>,
}

/// The capped index owns its keys and borrows rows across probe blocks.
/// Full joins keep their borrowed keys and compact row offsets in `value_join`.
struct CappedValueIndex<'a> {
    // Keep short posting lists inline without limiting repeated keys.
    keyed: FxHashMap<JKey, SmallVec<[&'a Row; 2]>>,
    hard: Vec<&'a Row>,
}

impl<'a> CappedValueIndex<'a> {
    fn new(graph: &Graph, right: &'a Bindings, col: usize) -> Self {
        #[cfg(test)]
        INDEX_BUILDS.set(INDEX_BUILDS.get() + 1);
        let mut index = Self {
            keyed: FxHashMap::default(),
            hard: Vec::new(),
        };
        for row in &right.rows {
            match key_of(graph, row[col]) {
                JKey::Hard => index.hard.push(row),
                key => index.keyed.entry(key).or_default().push(row),
            }
        }
        index
    }
}

impl<'a> CappedBuild<'a> {
    // A direct scan applies the same coarse key test as a bucket lookup.
    // A hard key on either side always reaches the exact residual checks.
    fn candidates<'b>(&'b self, graph: &'b Graph, key: JKey) -> impl Iterator<Item = &'a Row> + 'b {
        let (matches, hard, scan) = match &self.index {
            Some(index) if key != JKey::Hard => {
                (index.keyed.get(&key), index.hard.as_slice(), &[][..])
            }
            _ => (None, &[][..], self.right.rows.as_slice()),
        };
        let direct = scan.iter().filter(move |row| {
            key == JKey::Hard || candidate_key(graph, row[self.col], |other| *other == key)
        });
        matches
            .into_iter()
            .flatten()
            .chain(hard)
            .copied()
            .chain(direct)
    }

    fn probe_capped(
        &mut self,
        graph: &Graph,
        local: &LocalVocab,
        left: Bindings,
        lv: &Variable,
        residual: &[Expression],
        cap: usize,
    ) -> Result<Bindings, String> {
        #[cfg(test)]
        PROBE_ROWS.set(PROBE_ROWS.get() + left.rows.len());
        let lc = left.col(lv).expect("probe key");
        if self.index.is_none() && worth_indexing(graph, &left.rows, lc, &self.right.rows, self.col)
        {
            self.index = Some(CappedValueIndex::new(graph, self.right, self.col));
        }
        let mut vars = left.vars;
        vars.extend_from_slice(&self.right.vars);
        let mut out = Bindings::unsorted(vars, Vec::new());
        // The original FILTERs include the exact equality, so they also
        // decide hard pairs and reject coarse numeric key collisions.
        let checks: Vec<_> = residual
            .iter()
            .map(|f| compile_expr(f, &out, local))
            .collect();
        for l in left.rows {
            'pair: for r in self.candidates(graph, key_of(graph, l[lc])) {
                #[cfg(test)]
                CAPPED_PAIRS.set(CAPPED_PAIRS.get() + 1);
                let mut row = l.clone();
                row.extend_from_slice(r);
                for check in &checks {
                    let value = eval_compiled(graph, local, &out, &row, check)?;
                    if !effective_boolean(&value, local.ebv_semantics) {
                        continue 'pair;
                    }
                }
                out.rows.push(row);
                if out.rows.len() == cap {
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }
}

/// Hash-joins two variable-disjoint relations on `left.?lv = right.?rv` under SPARQL
/// VALUE-equality semantics: keyable rows go through an id-free [`JKey`] hash table;
/// [`JKey::Hard`] rows are paired by the exact evaluator against every opposite row
/// (today's semantics for exactly those rows). Emits `left ++ right` rows; the
/// caller's residual FILTER pass performs the exact recheck on every emitted pair.
#[inline(never)]
fn value_join(
    graph: &Graph,
    local: &LocalVocab,
    left: Bindings,
    lv: &Variable,
    right: Bindings,
    rv: &Variable,
) -> Result<Bindings, String> {
    let (Some(lc), Some(rc)) = (left.col(lv), right.col(rv)) else {
        // Defensive: an edge variable missing from its relation (cannot happen for
        // BGP-derived bindings) — fall back to the generic join (cross product).
        return Ok(join_bindings(left, right));
    };
    let lkeys: Vec<JKey> = left.rows.iter().map(|r| key_of(graph, r[lc])).collect();
    let rkeys: Vec<JKey> = right.rows.iter().map(|r| key_of(graph, r[rc])).collect();

    let mut out_vars = left.vars.clone();
    out_vars.extend(right.vars.iter().cloned());
    let mut rows: Vec<Row> = Vec::new();
    let emit = |rows: &mut Vec<Row>, l: &Row, r: &Row| {
        let mut row = l.clone();
        row.extend_from_slice(r);
        rows.push(row);
    };

    // Keyed rows: build on the right, probe with the left.
    let mut table: FxHashMap<&JKey, Vec<u32>> = FxHashMap::default();
    for (ri, k) in rkeys.iter().enumerate() {
        if !matches!(k, JKey::Hard) {
            table.entry(k).or_default().push(ri as u32);
        }
    }
    for (li, lk) in lkeys.iter().enumerate() {
        if matches!(lk, JKey::Hard) {
            continue;
        }
        if let Some(idx) = table.get(lk) {
            for &ri in idx {
                emit(&mut rows, &left.rows[li], &right.rows[ri as usize]);
            }
        }
    }

    // Hard rows: exact evaluator against every opposite row. The three loops
    // partition the product — keyed×keyed above, hard-left×all, keyed-left×hard-right
    // — so no pair is emitted twice.
    let scratch = Bindings::unsorted(vec![lv.clone(), rv.clone()], Vec::new());
    let (ea, eb) = (Expression::Variable(lv.clone()), Expression::Variable(rv.clone()));
    let pair_true = |ida: Id, idb: Id| -> Result<bool, String> {
        Ok(effective_boolean(&equal_expr(graph, local, &scratch, &[ida, idb], &ea, &eb)?, local.ebv_semantics))
    };
    for (li, lk) in lkeys.iter().enumerate() {
        if !matches!(lk, JKey::Hard) {
            continue;
        }
        let ida = left.rows[li][lc];
        for (ri, rrow) in right.rows.iter().enumerate() {
            if pair_true(ida, rrow[rc])? {
                emit(&mut rows, &left.rows[li], &right.rows[ri]);
            }
        }
    }
    for (ri, rk) in rkeys.iter().enumerate() {
        if !matches!(rk, JKey::Hard) {
            continue;
        }
        let idb = right.rows[ri][rc];
        for (li, lk) in lkeys.iter().enumerate() {
            if matches!(lk, JKey::Hard) {
                continue;
            }
            if pair_true(left.rows[li][lc], idb)? {
                emit(&mut rows, &left.rows[li], &right.rows[ri]);
            }
        }
    }
    Ok(Bindings::unsorted(out_vars, rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{query, query_with_budget, QueryBudget};

    const PFX: &str = concat!(
        "PREFIX ex: <http://ex/> ",
        "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ",
    );

    fn load(nt: &str) -> Graph {
        Graph::load_str(nt, "ntriples").unwrap()
    }

    /// Order-independent result bag: each row as sorted `var=term` cells, rows sorted.
    fn bag(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let r = query(g, q).unwrap();
        let mut bag: Vec<Vec<String>> = r
            .rows
            .iter()
            .map(|row| {
                let mut cells: Vec<String> = r
                    .vars
                    .iter()
                    .zip(row.iter())
                    .map(|(v, cell)| match cell {
                        Some(t) => format!("{}={}", v, t),
                        None => format!("{}=UNBOUND", v),
                    })
                    .collect();
                cells.sort();
                cells
            })
            .collect();
        bag.sort();
        bag
    }

    /// The load-bearing differential: the SAME query through the value-join path
    /// (asserting it actually FIRED) and through the verbatim path (kill switch),
    /// which must produce the SAME bag. Returns the bag.
    fn assert_on_off_equal(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        let on = bag(g, q);
        let after = fired();
        assert!(after > before, "value-join must fire for this shape: {}", q);
        set_disabled(true);
        let off = bag(g, q);
        set_disabled(false);
        assert_eq!(fired(), after, "disabled value-join ran: {q}");
        assert_eq!(on, off, "value-join result differs from the verbatim path: {}", q);
        on
    }

    fn assert_uncapped_join(g: &Graph, q: &str) -> Vec<Vec<String>> {
        INDEX_BUILDS.set(0);
        let rows = assert_on_off_equal(g, q);
        assert_eq!(
            INDEX_BUILDS.get(),
            0,
            "full join built the capped index: {q}"
        );
        rows
    }

    /// Asserts the pass does NOT fire (decline witness) and returns the bag.
    fn assert_declines(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        let out = bag(g, q);
        assert_eq!(fired(), before, "value-join must DECLINE for this shape: {}", q);
        out
    }

    fn iri_id(g: &Graph, iri: &str) -> Id {
        let node = oxrdf::NamedNode::new(iri).unwrap();
        g.id_of(&Term::NamedNode(node)).unwrap()
    }

    fn with_scans<T>(run: impl FnOnce() -> T) -> (T, Vec<IdPattern>) {
        SCANS.set(Some(Vec::new()));
        let result = run();
        (result, SCANS.take().unwrap())
    }

    #[test]
    fn literal_seed_restricts_the_physical_object_scan() {
        let g = Graph::load_str(
            &format!(r#"{PFX} ex:a ex:p "x", true . ex:b ex:p "y", "1"^^xsd:boolean, false ."#),
            "turtle",
        )
        .unwrap();
        let p = iri_id(&g, "http://ex/p");
        let id = |s, dt| {
            g.id_of(&Term::Literal(Literal::new_typed_literal(s, dt)))
                .unwrap()
        };
        for (constant, ids) in [
            (r#""x""#, vec![id("x", xsd::STRING)]),
            (
                "true",
                vec![id("true", xsd::BOOLEAN), id("1", xsd::BOOLEAN)],
            ),
        ] {
            let q = format!("{PFX} SELECT ?s ?v WHERE {{ ?s ex:p ?v FILTER(?v = {constant}) }}");
            let (rows, scans) = with_scans(|| assert_on_off_equal(&g, &q));
            assert_eq!(rows.len(), ids.len());
            let mut expected: Vec<_> = ids
                .into_iter()
                .map(|id| [None, Some(p), Some(id)])
                .collect();
            // The last scan is the disabled run of the same query.
            expected.push([None, Some(p), None]);
            assert_eq!(scans, expected, "{q}");
            let dry = crate::explain(&g, &q).unwrap();
            assert_eq!(dry.matches("1. scan").count(), rows.len(), "{dry}");
            #[cfg(feature = "explain-json")]
            {
                let plan = crate::explain_plan(&g, &q).unwrap();
                let bgp = &plan.children[0];
                assert_eq!(bgp.estimated, Some(rows.len() as f64));
                let actual = crate::explain_plan_analyze(&g, &q).unwrap();
                assert_eq!(actual.operator, bgp.operator);
                assert_eq!(actual.estimated, bgp.estimated);
                assert_eq!(actual.actual, Some(rows.len()));
            }
        }
    }

    #[test]
    fn literal_seed_keeps_the_selective_end_of_a_skewed_chain_first() {
        const N: usize = 64;
        let mut ttl = String::from(
            "PREFIX : <urn:> :extra1 :at :hub . :extra2 :at :hub . :d0 :good true .\n",
        );
        for i in 0..N {
            ttl.push_str(&format!(
                ":s{i} :flag \"x\" ; :at :hub . :u{i} :flag \"y\" ; :good true .\n"
            ));
        }
        for i in 0..2 * N {
            ttl.push_str(&format!(":hub :to :d{i} .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE {
            ?s :flag ?v . ?s :at ?h . ?h :to ?y . ?y :good true . FILTER(?v = "x")
        }"#;
        let run = || {
            PEAK_ROWS.set(0);
            let rows = bag(&g, q);
            (rows, PEAK_ROWS.get())
        };
        // Exercise the greedy planner even in a build with DP enabled.
        #[cfg(feature = "dp-planner")]
        let run = || crate::without_dp_planner(run);
        let (rows, peak) = run();
        set_disabled(true);
        let (unseeded, baseline_peak) = run();
        set_disabled(false);
        let mut expected: Vec<_> = (0..N).map(|i| vec![format!("?s=<urn:s{i}>")]).collect();
        expected.sort();
        assert_eq!(rows, expected);
        assert_eq!(rows, unseeded);
        assert_eq!(baseline_peak, N + 2);
        assert_eq!(peak, baseline_peak);
    }

    #[test]
    fn literal_seed_declines_enumeration_over_a_pushed_range() {
        let ttl: String = (0..40)
            .map(|i| format!("<urn:s{i}> <urn:p> {i} ; <urn:q> true .\n"))
            .collect();
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = "SELECT ?s WHERE { { ?s <urn:p> ?v FILTER(?v >= 39) } FILTER(?v = 39) }";
        SCAN_COMPARISONS.set(0);
        assert_eq!(assert_declines(&g, q), vec![vec!["?s=<urn:s39>"]]);
        assert_eq!(SCAN_COMPARISONS.get(), 1);
        // Both comparisons after the pushed range must still eliminate rows.
        let tail = "SELECT ?s WHERE {
            { { ?s <urn:p> ?v FILTER(?v >= 35) } FILTER(?v = 39) } FILTER(?v < 39)
        }";
        assert!(assert_declines(&g, tail).is_empty());
        let plan = crate::explain(&g, q).unwrap();
        assert!(plan.contains("filter ?v >= 39 pushed into scan"), "{plan}");
        assert!(!plan.contains("literal seed"), "{plan}");
        // The same filtered anchor wins even with an unfiltered sibling.
        let joined = q.replace("} FILTER(?v =", "} ?s <urn:q> ?n . FILTER(?v =");
        assert_eq!(assert_declines(&g, &joined), vec![vec!["?s=<urn:s39>"]]);
    }

    #[test]
    fn literal_seed_keeps_a_pushed_range_on_the_other_pattern_first() {
        let mut ttl = String::from("PREFIX : <urn:>\n");
        for i in 0..1000 {
            let status = if i % 2 == 0 { "closed" } else { "active" };
            ttl.push_str(&format!(":s{i} :rank {i} ; :status \"{status}\" .\n"));
            if i % 2 == 1 {
                ttl.push_str(&format!(":extra{i} :status \"closed\" .\n"));
            }
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE {
            { ?s :rank ?r FILTER(?r >= 999) }
            ?s :status ?v . FILTER(?v = "active")
        }"#;
        let run = || with_scans(|| bag(&g, q));
        #[cfg(feature = "dp-planner")]
        let run = || crate::without_dp_planner(run);
        PEAK_ROWS.set(0);
        let (rows, scans) = run();
        assert_eq!(rows, vec![vec!["?s=<urn:s999>"]]);
        assert_eq!(scans[0], [None, Some(iri_id(&g, "urn:rank")), None]);
        // With exactly one join, its input is the first scan's output.
        assert_eq!(PEAK_ROWS.get(), 1);
        let dry = crate::explain(&g, q).unwrap();
        assert!(dry.contains("1. scan ?s <urn:rank> ?r"), "{dry}");
        assert!(!dry.contains("literal seed"), "{dry}");
    }

    #[test]
    fn literal_seed_explain_uses_the_visible_named_graph() {
        let g = Graph::load_dataset(
            r#"PREFIX : <urn:> :default :status "closed" .
                :g { :a :status "active" . }
                :other { :b :status "closed" . }"#,
            "trig",
        )
        .unwrap();
        let name = Term::NamedNode(oxrdf::NamedNode::new("urn:g").unwrap());
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE {
            GRAPH :g { ?s :status ?v FILTER(?v = "active") }
        }"#;
        let check = |query: &str| {
            let (dry, scans) = with_scans(|| crate::explain(&g, query).unwrap());
            assert!(scans.is_empty());
            let (analyzed, scans) = with_scans(|| crate::explain_analyze(&g, query).unwrap());
            // FROM NAMED rebuilds the dictionary. Compare the dry ID with the
            // probe in that active graph, even when it differs from the store.
            let [[None, Some(_), Some(active)]] = scans[..] else {
                panic!("expected one bound status probe, got {scans:?}");
            };
            let label = format!(r#"literal seed ?v = "active" (ID {active})"#);
            assert!(dry.contains(&label), "{dry}");
            assert!(dry.contains(r#"1. scan ?s <urn:status> "active""#), "{dry}");
            assert_eq!(analyzed.matches(&label).count(), 2, "{analyzed}");
            assert_eq!(bag(&g, query), vec![vec!["?s=<urn:a>"]]);
            #[cfg(feature = "explain-json")]
            {
                let dry = crate::explain_plan(&g, query).unwrap();
                let actual = crate::explain_plan_analyze(&g, query).unwrap();
                let bgp = |mut node: &crate::PlanNode| {
                    while !node.children.is_empty() {
                        node = &node.children[0];
                    }
                    assert!(node.operator.contains(&label), "{node:?}");
                    assert_eq!(node.estimated, Some(1.0));
                };
                bgp(&dry);
                bgp(&actual);
                assert_eq!(actual.actual, Some(1));
            }
        };
        check(q);
        check(&q.replace("WHERE", "FROM NAMED :g WHERE"));
        check(
            r#"PREFIX : <urn:> SELECT ?s WHERE {
            GRAPH :other { GRAPH :g { ?s :status ?v FILTER(?v = "active") } }
        }"#,
        );
        let view = crate::DatasetView {
            base: &g,
            named: [name].into_iter().collect::<FxHashSet<_>>().into(),
            default: crate::DefaultGraphMode::Empty,
        };
        crate::with_view(&view, || check(q));
        let hidden = q.replace("WHERE", "FROM NAMED :other WHERE");
        let check_absent = |query: &str| {
            let (text, scans) = with_scans(|| crate::explain_analyze(&g, query).unwrap());
            assert!(scans.is_empty());
            assert!(!text.contains(r#"literal seed ?v = "active""#), "{text}");
            assert!(text.contains("Total: 0 result"), "{text}");
            #[cfg(feature = "explain-json")]
            assert_eq!(
                crate::explain_plan(&g, query).unwrap().children[0].children[0].estimated,
                Some(0.0)
            );
        };
        check_absent(&hidden);
        let hidden_view = crate::DatasetView {
            named: Default::default(),
            ..view
        };
        crate::with_view(&hidden_view, || check_absent(q));
    }

    #[test]
    fn literal_seed_explain_defers_variable_graph_ids() {
        let g = Graph::load_dataset(
            r#"PREFIX : <urn:> :default :status "active" .
                :g { :a :status "active" . } :other { :b :status "closed" . }"#,
            "trig",
        )
        .unwrap();
        let q = r#"SELECT ?s WHERE { GRAPH ?g { ?s <urn:status> ?v FILTER(?v = "active") } }"#;
        let dry = crate::explain(&g, q).unwrap();
        assert!(!dry.contains("literal seed"), "{dry}");
        assert!(dry.contains("deferred"), "{dry}");
        let (analyzed, scans) = with_scans(|| crate::explain_analyze(&g, q).unwrap());
        assert_eq!(scans.len(), 1);
        assert!(scans[0][2].is_some());
        assert_eq!(analyzed.matches(r#"literal seed ?v = "active""#).count(), 1);
        assert_eq!(bag(&g, q), vec![vec!["?s=<urn:a>"]]);
        #[cfg(feature = "explain-json")]
        {
            let dry = crate::explain_plan(&g, q).unwrap();
            let bgp = &dry.children[0].children[0];
            assert_eq!(bgp.estimated, None);
            assert!(!bgp.operator.contains("literal seed"));
            let actual = crate::explain_plan_analyze(&g, q).unwrap();
            assert_eq!(actual.actual, Some(1));
            assert_eq!(actual.children.len(), 2);
        }
    }

    #[test]
    fn literal_seed_explain_respects_component_filter_scope() {
        let g = Graph::load_str(
            r#"PREFIX : <urn:> :a :status "active" ; :user "a" . :b :status "closed" ."#,
            "turtle",
        )
        .unwrap();
        let active = g
            .id_of(&Term::Literal(Literal::new_simple_literal("active")))
            .unwrap();
        for (body, object) in [
            (
                r#"?s :status ?v . ?k :user ?w FILTER(?v = ?w && ?v = "active")"#,
                None,
            ),
            (
                r#"{ ?s :status ?v FILTER(?v = "active") } ?k :user ?w FILTER(?v = ?w)"#,
                Some(active),
            ),
        ] {
            let q = format!("PREFIX : <urn:> SELECT ?s WHERE {{ {body} }}");
            let dry = crate::explain(&g, &q).unwrap();
            let (analyzed, scans) = with_scans(|| crate::explain_analyze(&g, &q).unwrap());
            assert_eq!(
                scans,
                [
                    [None, Some(iri_id(&g, "urn:status")), object],
                    [None, Some(iri_id(&g, "urn:user")), None],
                ]
            );
            assert!(assert_on_off_equal(&g, &q).is_empty());
            let label = r#"literal seed ?v = "active""#;
            assert!(dry.contains("component value join"), "{dry}");
            assert_eq!(dry.contains(label), object.is_some(), "{dry}");
            assert_eq!(
                analyzed.matches(label).count(),
                2 * usize::from(object.is_some()),
                "{analyzed}"
            );
            #[cfg(feature = "explain-json")]
            {
                let dry = crate::explain_plan(&g, &q).unwrap();
                let actual = crate::explain_plan_analyze(&g, &q).unwrap();
                for node in [&dry.children[0], &actual] {
                    assert!(node.operator.contains("component value join"), "{node:?}");
                    assert_eq!(node.operator.contains(label), object.is_some(), "{node:?}");
                    assert_eq!(
                        node.estimated,
                        Some(if object.is_some() { 1.0 } else { 2.0 })
                    );
                }
                assert_eq!(actual.actual, Some(0));
            }
        }
    }

    #[test]
    fn literal_seed_analyze_omits_probes_skipped_during_preparation() {
        let g = Graph::load_str(r#"<urn:s> <urn:p> "a" ."#, "turtle").unwrap();
        let a = g
            .id_of(&Term::Literal(Literal::new_simple_literal("a")))
            .unwrap();
        let label = format!(r#"literal seed ?v = "a" (ID {a})"#);
        // Both return zero rows. The absent predicate stops preparation, while
        // urn:s resolves in the dictionary but has no triples as a predicate.
        for (body, expected) in [
            ("?s <urn:p> ?v . ?s <urn:missing> ?o", vec![]),
            (
                "?s <urn:s> ?v",
                vec![[None, Some(iri_id(&g, "urn:s")), Some(a)]],
            ),
        ] {
            let q = format!(r#"SELECT ?s WHERE {{ {body} . FILTER(?v = "a") }}"#);
            assert!(assert_on_off_equal(&g, &q).is_empty());
            let check = |trace: &str, scans: Vec<IdPattern>| {
                assert_eq!(scans, expected, "{q}");
                if expected.is_empty() {
                    assert!(!trace.contains("literal seed"), "{trace}");
                } else {
                    assert!(trace.contains(&label), "{trace}");
                }
            };
            let (text, scans) = with_scans(|| crate::explain_analyze(&g, &q).unwrap());
            let (_, trace) = text.split_once("Execution trace").unwrap();
            assert!(trace.contains("Total: 0 result"), "{trace}");
            check(trace, scans);
            #[cfg(feature = "explain-json")]
            {
                let (plan, scans) = with_scans(|| crate::explain_plan_analyze(&g, &q).unwrap());
                assert_eq!(plan.actual, Some(0));
                check(&plan.operator, scans);
            }
        }
    }

    #[test]
    fn literal_seed_explain_distinguishes_enumeration_from_a_dictionary_miss() {
        let g = Graph::load_str(r#"<urn:s> <urn:label> "x"@en, "y"@en ."#, "turtle").unwrap();
        for (tag, enumerated) in [("@en", true), ("", false)] {
            let q =
                format!(r#"SELECT ?s WHERE {{ ?s <urn:label> ?v FILTER(?v = "missing"{tag}) }}"#);
            let text = crate::explain_analyze(&g, &q).unwrap();
            let (_, trace) = text.split_once("Execution trace").unwrap();
            let check = |s: &str| {
                assert_eq!(s.contains("no scans run"), !enumerated, "{s}");
                assert_eq!(s.contains("no candidate probes"), enumerated, "{s}");
            };
            check(trace);
            #[cfg(feature = "explain-json")]
            {
                let actual = crate::explain_plan_analyze(&g, &q).unwrap();
                check(&actual.operator);
                assert_eq!(actual.actual, Some(0));
            }
        }
    }

    #[test]
    fn literal_seed_explain_replays_the_bound_scan_and_respects_budgets() {
        let g = Graph::load_str(
            r#"PREFIX : <urn:> :a :p "x" ; :q 1 . :b :p "y" ; :q 2 . :c :p "z" ."#,
            "turtle",
        )
        .unwrap();
        let q = r#"PREFIX : <urn:> SELECT ?s WHERE { ?s :p ?v . ?s :q ?n FILTER(?v = "x") }"#;
        let p = iri_id(&g, "urn:p");
        let x = g
            .id_of(&Term::Literal(Literal::new_simple_literal("x")))
            .unwrap();
        let (dry, scans) = with_scans(|| crate::explain(&g, q).unwrap());
        assert!(scans.is_empty());
        let (analyze, scans) = with_scans(|| crate::explain_analyze(&g, q).unwrap());
        assert_eq!(scans[0], [None, Some(p), Some(x)]);
        for plan in [&dry, &analyze] {
            assert!(
                plan.contains(r#"1. scan ?s <urn:p> "x" (est 1 rows"#),
                "{plan}"
            );
            assert!(!plan.contains("1. scan ?s <urn:q>"), "{plan}");
        }
        // ASK and LIMIT use the capped join chain, which keeps the original scan.
        let ask = q.replace("SELECT ?s", "ASK");
        for capped in [format!("{q} LIMIT 1"), format!("{ask} ORDER BY ?s"), ask] {
            let (plan, scans) = with_scans(|| crate::explain_analyze(&g, &capped).unwrap());
            assert_eq!(scans[0], [None, Some(iri_id(&g, "urn:q")), None]);
            assert!(plan.contains("1. scan ?s <urn:q> ?n"), "{plan}");
            assert!(!plan.contains("literal seed"), "{plan}");
            assert!(!crate::explain(&g, &capped)
                .unwrap()
                .contains("literal seed"));
            #[cfg(feature = "explain-json")]
            assert!(!crate::explain_plan(&g, &capped)
                .unwrap()
                .to_json()
                .contains("literal seed"));
        }
        let missing = q.replace(r#""x""#, r#""absent""#);
        let (empty, scans) = with_scans(|| crate::explain_analyze(&g, &missing).unwrap());
        assert!(empty.contains("no candidates (no scans run)"), "{empty}");
        assert!(!empty.contains("1. scan"), "{empty}");
        assert!(scans.is_empty());
        let budget = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        let limited = crate::explain_analyze_with_budget(&g, q, &budget).unwrap();
        assert!(limited.contains("1. scan ?s <urn:q> ?n"), "{limited}");
        assert!(!limited.contains("literal seed"), "{limited}");
    }

    #[test]
    fn literal_seed_explain_defers_enumeration_and_traces_actual_ids() {
        let g = Graph::load_str(r#"<urn:s> <urn:p> "x"@en, "y"@fr ."#, "turtle").unwrap();
        let q = r#"SELECT ?s WHERE { ?s <urn:p> ?v FILTER(?v = "x"@EN) }"#;
        let dry = crate::explain(&g, q).unwrap();
        assert!(dry.contains("fallback plan"), "{dry}");
        #[cfg(feature = "explain-json")]
        {
            let plan = crate::explain_plan(&g, q).unwrap();
            assert!(plan.children[0].operator.contains("fallback plan"));
        }
        assert!(dry.contains("1. scan ?s <urn:p> ?v (est 2 rows"), "{dry}");
        let (analyze, scans) = with_scans(|| crate::explain_analyze(&g, q).unwrap());
        let lit = Literal::new_language_tagged_literal("x", "en").unwrap();
        let id = g.id_of(&Term::Literal(lit)).unwrap();
        assert_eq!(scans.len(), 1);
        assert_eq!(scans[0][2], Some(id));
        let (_, trace) = analyze.split_once("Execution trace").unwrap();
        assert!(
            trace.contains(&format!("literal seed ?v = \"x\"@en (ID {id})")),
            "{trace}"
        );
    }

    #[test]
    fn literal_seed_preserves_aliases_and_rechecks_collisions() {
        let g = Graph::load_str(
            r#"@prefix ex: <http://ex/> .
               @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
               ex:s ex:p "01"^^xsd:integer, 1.0, 1.00000000000000001,
                           "0.1"^^xsd:float, "1"^^xsd:boolean, "x"@en, "x" .
               ex:s ex:q "01"^^xsd:integer, 1.0, 1.00000000000000001,
                           "0.1"^^xsd:float, "1"^^xsd:boolean, "x"@en, "x" ."#,
            "turtle",
        )
        .unwrap();
        // None of the first four constants occurs verbatim. A shared variable
        // joins by term identity even when several ids pass the value filter.
        for (constant, expected) in [
            ("1.00", 2),
            ("1.000000000000000010", 1),
            ("0.1", 1),
            ("true", 1),
            (r#""x"@EN"#, 1),
            (r#""x"^^xsd:string"#, 1),
            (r#""missing""#, 0),
        ] {
            let q = format!(
                "{PFX} SELECT ?v WHERE {{ ?s ex:p ?v . ?s ex:q ?v . FILTER(BOUND(?s) && {constant} = ?v) }}"
            );
            let rows = assert_on_off_equal(&g, &q);
            assert_eq!(rows.len(), expected, "{q}: {rows:?}");
        }
    }

    #[test]
    fn literal_seed_merges_different_join_orders_by_variable() {
        // The smaller side flips between the two ids. Seeding ?v splits
        // the patterns, so each product can have a different column order.
        let g = Graph::load_str(
            &format!(
                r#"{PFX}
                   ex:a ex:p true .
                   ex:b ex:p "1"^^xsd:boolean .
                   ex:c ex:p "1"^^xsd:boolean .
                   ex:d ex:q true .
                   ex:e ex:q true .
                   ex:f ex:q "1"^^xsd:boolean ."#
            ),
            "turtle",
        )
        .unwrap();
        let q =
            format!("{PFX} SELECT ?s ?t ?v WHERE {{ ?s ex:p ?v . ?t ex:q ?v FILTER(true = ?v) }}");
        assert_eq!(assert_on_off_equal(&g, &q).len(), 4);
    }

    #[test]
    fn literal_seed_randomized_bags() {
        let terms = [
            r#""a""#,
            r#""b""#,
            r#""a"@en"#,
            r#""a"@fr"#,
            r#""a"^^ex:dt"#,
            "true",
            r#""1"^^xsd:boolean"#,
            "false",
            "0",
            r#""-0"^^xsd:double"#,
            "1",
            "1.0",
            "1.00000000000000001",
            r#"" 1"^^xsd:integer"#,
            r#""NaN"^^xsd:double"#,
            "ex:a",
        ];
        let mut state = 2796_u64;
        let mut draw = |n| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as usize % n
        };
        for trial in 0..20 {
            let mut ttl = format!("{PFX}\n");
            for i in 0..48 {
                let term = terms[draw(terms.len())];
                let subject = draw(12);
                ttl.push_str(&format!("ex:s{subject} ex:p {term} ; ex:q ex:o{i} .\n"));
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let g = if trial % 2 == 0 {
                g.into_compressed()
            } else {
                g
            };
            for constant in [
                r#""a""#,
                r#""a"@EN"#,
                r#""a"^^ex:dt"#,
                "true",
                "0.0",
                "1.00",
            ] {
                let eq = if draw(2) == 0 {
                    format!("?v = {constant}")
                } else {
                    format!("{constant} = ?v")
                };
                // Projecting out ?o leaves duplicate solutions in the joined case.
                let join = if draw(2) == 0 { "" } else { "?s ex:q ?o ." };
                let q = format!(
                    "{PFX} SELECT ?s ?v WHERE {{ ?s ex:p ?v . {join} FILTER({eq} && ?s != ex:s3) }}"
                );
                assert_on_off_equal(&g, &q);
            }
        }
    }

    #[test]
    fn literal_seed_requires_a_mandatory_safe_equality() {
        let g = load("<http://ex/s> <http://ex/p> \"x\" .\n<http://ex/t> <http://ex/p> \"y\" .\n");
        let select = |e: &str| format!("{PFX} SELECT ?v WHERE {{ ?s ex:p ?v . FILTER({e}) }}");
        let q = select(r#"?v = "x""#);
        assert_eq!(assert_on_off_equal(&g, &q).len(), 1);
        for (expr, n) in [
            (r#"?v = "x" || ?v = "y""#, 2),
            (r#"! (?v = "x")"#, 1),
            (r#"?v = "x" && STRLEN(?v) > 0"#, 1),
            (r#"?v = "1.0"^^xsd:float"#, 0),
            (r#"?v = "NaN"^^xsd:double"#, 0),
            (r#"sameTerm(?v, "x")"#, 1),
        ] {
            assert_eq!(assert_declines(&g, &select(expr)).len(), n, "{expr}");
        }
        let before = fired();
        let budget = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        assert_eq!(query_with_budget(&g, &q, &budget).unwrap().rows.len(), 1);
        assert_eq!(fired(), before);
    }

    #[test]
    fn literal_seed_checks_the_full_bucket_or_declines() {
        // Distinct lexical forms of one value. Truncating a large bucket
        // would silently drop valid bindings.
        let mut ttl = format!("{PFX}\n");
        for places in 1..=9 {
            ttl.push_str(&format!("ex:s ex:p 1.{} .\n", "0".repeat(places)));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let q = format!("{PFX} SELECT ?v WHERE {{ ex:s ex:p ?v FILTER(?v = 1 && BOUND(?v)) }}");
        assert_eq!(assert_declines(&g, &q).len(), 9);
        let restricted = q.replace("ex:s ex:p ?v", "ex:s ex:p ?v . ex:s ex:q ?v");
        ttl.push_str("ex:s ex:q 1.000 .\n");
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        assert_eq!(assert_on_off_equal(&g, &restricted).len(), 1);
    }

    #[test]
    fn literal_seed_matches_language_equality_on_updated_graphs() {
        let mut g = load("<http://ex/s> <http://ex/p> \"hi\"@en .\n");
        let q = format!(r#"{PFX} SELECT ?v WHERE {{ ?s ex:p ?v FILTER(?v = "hi"@EN) }}"#);
        assert_eq!(assert_on_off_equal(&g, &q).len(), 1);
        crate::update_in_place(
            &mut g,
            &format!(r#"{PFX} INSERT DATA {{ ex:s ex:p "hi"@en--ltr, "hi"@en--rtl, "hi"@fr }}"#),
        )
        .unwrap();
        let rows = assert_on_off_equal(&g, &q);
        assert_eq!(rows.len(), 3);
        let oracle = q.replace(r#"?v = "hi"@EN"#, r#"!(?v != "hi"@EN)"#);
        assert_eq!(rows, assert_declines(&g, &oracle));
        // Variable joins share the same language key.
        let join =
            format!("{PFX} SELECT ?v ?w WHERE {{ ?s ex:p ?v . ?t ex:p ?w FILTER(?v = ?w) }}");
        assert_eq!(assert_on_off_equal(&g, &join).len(), 10);
    }

    #[test]
    fn capped_q12a_stops_at_first_verified_pair() {
        let graph = Graph::load_str(
            r#"@prefix : <http://ex/> .
               :a a :Article ; :creator :p1, :p2 .
               :b a :Inproc ; :creator :p3, :p4, :p5 .
               :p1 :name "shared" . :p2 :name "shared" .
               :p3 :name "shared" . :p4 :name "shared" . :p5 :name "shared" ."#,
            "turtle",
        )
        .unwrap();
        let body = "?a a ex:Article ; ex:creator ?p . ?p ex:name ?x .
                    ?b a ex:Inproc ; ex:creator ?q . ?q ex:name ?y . FILTER(?x = ?y)";
        let ask = format!("{PFX} ASK {{ {body} }}");
        CAPPED_PAIRS.set(0);
        assert!(crate::ask(&graph, &ask).unwrap());
        assert_eq!(CAPPED_PAIRS.get(), 1, "stop inside a duplicate bucket");
        let select = format!("{PFX} SELECT ?x WHERE {{ {body} }} LIMIT 7");
        assert_eq!(assert_on_off_equal(&graph, &select).len(), 6);
    }

    #[test]
    fn capped_plan_replays_the_probe_and_literal_seeded_build() {
        let g =
            Graph::load_str(r#"PREFIX : <urn:> :a :p "x", "y" . :b :q "x" ."#, "turtle").unwrap();
        // The second component drives the cap. Only the build can seed a
        // literal lookup, since the probe already has its original scan.
        let body = r#"{ ?s <urn:p> ?x FILTER(?x = "x") }
                      { ?t <urn:q> ?y FILTER(?y = "x") } FILTER(?x = ?y)"#;
        let x = g
            .id_of(&Term::Literal(Literal::new_simple_literal("x")))
            .unwrap();
        let p = iri_id(&g, "urn:p");
        let q = iri_id(&g, "urn:q");
        let budget = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        for query in [
            format!("ASK {{ {body} }}"),
            format!("SELECT * WHERE {{ {body} }} LIMIT 1"),
        ] {
            let (dry, scans) = with_scans(|| crate::explain(&g, &query).unwrap());
            assert!(scans.is_empty());
            CAPPED_PAIRS.set(0);
            let (actual, scans) = with_scans(|| crate::explain_analyze(&g, &query).unwrap());
            assert_eq!(CAPPED_PAIRS.get(), 1);
            assert_eq!(scans, [[None, Some(q), None], [None, Some(p), Some(x)]]);
            for plan in [&dry, &actual] {
                assert!(plan.contains("component value join"), "{plan}");
                assert!(!plan.contains("cross product"), "{plan}");
                assert!(plan.contains("literal seed ?x"), "{plan}");
                assert!(!plan.contains("literal seed ?y"), "{plan}");
            }
            #[cfg(feature = "explain-json")]
            {
                let dry = crate::explain_plan(&g, &query).unwrap();
                let actual = crate::explain_plan_analyze(&g, &query).unwrap();
                let mut bgp = &dry;
                while let Some(child) = bgp.children.first() {
                    bgp = child;
                }
                assert!(bgp.operator.contains("component value join"));
                assert!(bgp.operator.contains("literal seed ?x"));
                assert_eq!(bgp.operator, actual.operator);
                assert_eq!(bgp.estimated, Some(1.0));
                assert_eq!(actual.estimated, bgp.estimated);
                assert_eq!(actual.actual, Some(1));
            }
            CAPPED_PAIRS.set(0);
            let fallback = crate::explain_analyze_with_budget(&g, &query, &budget).unwrap();
            assert_eq!(CAPPED_PAIRS.get(), 0);
            assert!(fallback.contains("cross product"), "{fallback}");
            assert!(!fallback.contains("component value join"), "{fallback}");
            assert!(!fallback.contains("literal seed"), "{fallback}");
        }
    }

    #[test]
    fn capped_join_probe_keeps_the_second_key_for_a_single_callback() {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        use std::sync::Arc;

        let g = Graph::load_str(
            "@prefix : <http://ex/> . :l :p 1, 2 . :r :q 1, 2, 3 .",
            "turtle",
        )
        .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let mut functions = crate::FunctionRegistry::new();
        functions.register("http://ex/accept", move |_| {
            Ok(Term::from(Literal::from(seen.fetch_add(1, Relaxed) == 0)))
        });
        // Only the second left key joins. Trimming to the first pair forces
        // a retry that evaluates the stateful right filter a second time.
        let q = format!(
            "{PFX} SELECT ?x WHERE {{
                {{ ex:l ex:p ?x . ex:r ex:q ?y . FILTER(?x = ?y) }}
                {{ VALUES ?x {{ 2 }} FILTER(ex:accept(?x)) }}
            }} LIMIT 1"
        );
        let dry = crate::explain(&g, &q).unwrap();
        assert!(dry.contains("cross product"), "{dry}");
        assert!(!dry.contains("component value join"), "{dry}");
        #[cfg(feature = "explain-json")]
        assert!(!crate::explain_plan(&g, &q)
            .unwrap()
            .to_json()
            .contains("component value join"));
        let result = crate::query_with_functions(&g, &q, &functions).unwrap();
        assert_eq!(calls.load(Relaxed), 1);
        assert_eq!(result.rows, [vec![Some(Term::from(Literal::from(2)))]]);
    }

    fn catalog(probes: std::ops::Range<usize>) -> Graph {
        let mut ttl = String::from("PREFIX : <urn:>\n");
        for id in probes {
            ttl.push_str(&format!(":incoming :externalId {id} .\n"));
        }
        for i in 0..4096 {
            ttl.push_str(&format!(":i{i} :id {i} .\n"));
        }
        Graph::load_str(&ttl, "turtle").unwrap()
    }

    #[test]
    fn capped_small_probes_scan_a_skewed_catalog_without_indexing() {
        let body = ":incoming :externalId ?x . ?item :id ?y . FILTER(?x = ?y)";
        for probes in [1, 2, 8] {
            let g = catalog(4095..4095 + probes);
            INDEX_BUILDS.set(0);
            PROBE_ROWS.set(0);
            PEAK_ROWS.set(0);
            assert!(crate::ask(&g, &format!("PREFIX : <urn:> ASK {{ {body} }}")).unwrap());
            assert_eq!(PROBE_ROWS.get(), probes);
            assert_eq!(INDEX_BUILDS.get(), 0, "{probes} probes");
            assert_eq!(PEAK_ROWS.get(), 1, "only materialize candidate rows");

            let q = format!("PREFIX : <urn:> SELECT ?item WHERE {{ {body} }} LIMIT 1");
            assert_eq!(assert_on_off_equal(&g, &q), [vec!["?item=<urn:i4095>"]]);
            assert_eq!(INDEX_BUILDS.get(), 0);
        }
    }

    #[test]
    fn capped_literal_catalog_cost_includes_key_bytes() {
        for width in [1024, 5] {
            let prefix = "a".repeat(width - 5);
            let mut ttl = String::from("PREFIX : <urn:>\n");
            for i in 0..20000 {
                ttl.push_str(&format!(":i{i} :abstract \"{prefix}{i:05}\" .\n"));
            }
            let counts = [2, 8, 10, 15, 16, 24];
            for k in counts {
                for i in 19999..19999 + k {
                    ttl.push_str(&format!(":incoming{k} :summary \"{prefix}{i:05}\" .\n"));
                }
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            for k in counts {
                // Only the last item matches. A local filter keeps all the
                // same rows but requires materializing the build first.
                for filtered in [false, true] {
                    let filter = if filtered {
                        "FILTER(?item != :absent)"
                    } else {
                        ""
                    };
                    let body = format!(
                        "{{ :incoming{k} :summary ?x . {{ ?item :abstract ?y {filter} }}
                            FILTER(?x = ?y) }}"
                    );
                    for ask in [true, false] {
                        INDEX_BUILDS.set(0);
                        PEAK_ROWS.set(0);
                        PROBE_ROWS.set(0);
                        if ask {
                            assert!(crate::ask(&g, &format!("PREFIX : <urn:> ASK {body}")).unwrap());
                        } else {
                            let q = format!("PREFIX : <urn:> SELECT ?item WHERE {body} LIMIT 1");
                            assert_eq!(bag(&g, &q), [vec!["?item=<urn:i19999>"]]);
                        }
                        assert_eq!(PROBE_ROWS.get(), k);
                        assert_eq!(
                            (INDEX_BUILDS.get(), PEAK_ROWS.get()),
                            (
                                usize::from(filtered && width == 5 && k >= 10),
                                if filtered { 20000 } else { 1 }
                            ),
                            "width={width} k={k} filtered={filtered} ask={ask}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn capped_index_cost_tracks_the_filtered_build_size() {
        let g = catalog(0..8);
        // The component filter keeps this on the shared materialized path.
        // The same eight lookups justify indexing only the smaller build.
        for (size, indexes) in [(32, 1), (4096, 0)] {
            let q = format!(
                "PREFIX : <urn:> SELECT ?item WHERE {{
                    :incoming :externalId ?x . {{ ?item :id ?y FILTER(?y < {size}) }}
                    FILTER(?x = ?y)
                }} LIMIT 9"
            );
            INDEX_BUILDS.set(0);
            assert_eq!(assert_on_off_equal(&g, &q).len(), 8);
            assert_eq!(INDEX_BUILDS.get(), indexes, "{size} build rows");
        }
    }

    #[test]
    fn capped_small_probes_keep_hard_keys_and_recheck_candidates() {
        let mut ttl = String::from(
            r#"PREFIX : <urn:> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
               :incoming :p 1.00000000000000001, 0.1, 2, 2.0 .
               :collision :q 1.00000000000000002 .
               :hard :q "0.1"^^xsd:float . :decimal :q 3.1 .
               :match :q 2 . :excluded :q 2 ."#,
        );
        for i in 10..266 {
            ttl.push_str(&format!(" :i{i} :q {i} ."));
        }
        for (extra, expected) in [("", 3), (r#" :incoming :p "3.1"^^xsd:float ."#, 4)] {
            let g = Graph::load_str(&format!("{ttl}{extra}"), "turtle").unwrap();
            let q = "PREFIX : <urn:> SELECT ?item WHERE {
                :incoming :p ?x . ?item :q ?y . FILTER(?x = ?y && ?item != :excluded)
            } LIMIT 10";
            INDEX_BUILDS.set(0);
            let rows = assert_on_off_equal(&g, q);
            assert_eq!(rows.len(), expected);
            assert_eq!(INDEX_BUILDS.get(), 0);
        }
    }

    #[cfg(feature = "explain-json")]
    #[test]
    fn capped_joins_trace_both_executed_inputs() {
        let g = Graph::load_str(
            "PREFIX : <urn:> :l :p 1 . :r :q 1 . :s :other 5 .",
            "turtle",
        )
        .unwrap();
        for (keyword, operator) in [("", "Join"), ("OPTIONAL", "LeftJoin (OPTIONAL)")] {
            let q = format!(
                "PREFIX : <urn:> SELECT ?x ?z WHERE {{
                {{ :l :p ?x . :r :q ?y . FILTER(?x = ?y) }}
                {keyword} {{ VALUES ?z {{ 5 }} }}
            }} LIMIT 1"
            );
            let plan = crate::explain_plan_analyze(&g, &q).unwrap();
            assert_eq!(plan.operator, operator);
            assert_eq!(plan.actual, Some(1));
            assert_eq!(plan.children.len(), 2);
            assert!(plan.children[0].operator.starts_with("BGP"));
            assert_eq!(plan.children[0].actual, Some(1));
            assert_eq!(plan.children[1].operator, "Values");
            assert_eq!(plan.children[1].actual, Some(1));
        }
        // The first capped left row misses. The full retry must replace
        // the failed probe, even inside another traced operator.
        let g = Graph::load_str("PREFIX : <urn:> :l :p 1, 2 .", "turtle").unwrap();
        let q = "PREFIX : <urn:> SELECT ?x WHERE {
            { :l :p ?x . VALUES ?x { 2 } } UNION { VALUES ?x { 3 } }
        } LIMIT 1";
        let plan = crate::explain_plan_analyze(&g, q).unwrap();
        assert_eq!(plan.operator, "Union");
        assert_eq!(plan.children.len(), 1);
        let join = &plan.children[0];
        assert_eq!(join.operator, "Join");
        assert_eq!(join.actual, Some(1));
        assert_eq!(join.children.len(), 2);
        assert_eq!(join.children[0].actual, Some(2));
        assert_eq!(join.children[1].operator, "Values");
    }

    #[cfg(feature = "explain-json")]
    #[test]
    fn capped_union_traces_only_executed_arms() {
        let q = "PREFIX : <urn:> SELECT ?x WHERE {
            { :l :p ?x . :r :q ?y . FILTER(?x = ?y) }
            UNION { VALUES ?x { 5 } }
        } LIMIT 1";
        for (rhs, hit) in [(2, false), (1, true)] {
            let data = format!("PREFIX : <urn:> :l :p 1 . :r :q {rhs} . :s :other 5 .");
            let g = Graph::load_str(&data, "turtle").unwrap();
            let plan = crate::explain_plan_analyze(&g, q).unwrap();
            assert_eq!(plan.operator, "Union");
            assert_eq!(plan.actual, Some(1));
            assert_eq!(plan.children.len(), if hit { 1 } else { 2 });
            assert!(plan.children[0].operator.contains("component value join"));
            assert_eq!(plan.children[0].actual, Some(usize::from(hit)));
            if !hit {
                assert_eq!(plan.children[1].operator, "Values");
                assert_eq!(plan.children[1].actual, Some(1));
            }
        }
    }

    #[test]
    fn capped_single_survivor_defers_index_until_a_later_block() {
        let mut ttl = String::from("PREFIX : <http://ex/> :duplicate :q 0 .\n");
        for i in 0..CAPPED_SEED_BLOCK + 64 {
            ttl.push_str(&format!(":l :p {i} . :r :q {i} .\n"));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        // The first block has one surviving probe and two matching items.
        // The second has enough probes to justify indexing the shared scan.
        let body = format!(
            "ex:l ex:p ?x . ?item ex:q ?y .
             FILTER(?x = ?y && (?x = 0 || ?x >= {CAPPED_SEED_BLOCK}))"
        );
        INDEX_BUILDS.set(0);
        CAPPED_PAIRS.set(0);
        assert!(crate::ask(&g, &format!("{PFX} ASK {{ {body} }}")).unwrap());
        assert_eq!(CAPPED_PAIRS.get(), 1, "stop inside the direct scan");
        assert_eq!(INDEX_BUILDS.get(), 0);

        CAPPED_BUILDS.set(0);
        CAPPED_PAIRS.set(0);
        let q = format!("{PFX} SELECT ?x WHERE {{ {body} }} LIMIT 3");
        let rows = query(&g, &q).unwrap().rows;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], rows[1]);
        assert_ne!(rows[1], rows[2]);
        assert_eq!(CAPPED_BUILDS.get(), 1, "reuse the scanned rows");
        assert_eq!(INDEX_BUILDS.get(), 1, "index for the second block");
        assert_eq!(CAPPED_PAIRS.get(), 3, "honor the remaining cap");
    }

    #[test]
    fn capped_probe_continues_after_rejected_blocks_and_uses_remaining_cap() {
        let mut ttl = String::from("@prefix : <http://ex/> .\n");
        for i in 0..1200 {
            ttl.push_str(&format!(":l :p {i} . :r :q {i} .\n"));
        }
        ttl.push_str(":l :p 1200 .");
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        // Only the inline integer varies, so every index gives the same
        // order. The smaller seed ?y has no passing pair in its first block.
        let body = "ex:l ex:p ?x . ex:r ex:q ?y . FILTER(?x = ?y && ?x + ?y >= 2200)";
        let q = format!("{PFX} SELECT ?x WHERE {{ {body} }}");
        let full: Vec<_> = (0..1200)
            .map(|n| vec![format!("?x={}", Literal::from(n))])
            .collect();
        CAPPED_PAIRS.set(0);
        PROBE_ROWS.set(0);
        CAPPED_BUILDS.set(0);
        INDEX_BUILDS.set(0);
        assert_eq!(bag(&g, &format!("{q} LIMIT 101")), full[1100..]);
        assert_eq!(CAPPED_BUILDS.get(), 1, "reuse the build across blocks");
        assert_eq!(INDEX_BUILDS.get(), 1, "reuse the index across blocks");
        assert_eq!(CAPPED_PAIRS.get(), 1200, "exhaust both blocks");
        assert_eq!(PROBE_ROWS.get(), 1200, "drive the smaller seed");
        PROBE_ROWS.set(0);
        assert!(crate::ask(&g, &format!("{PFX} ASK {{ {body} }}")).unwrap());
        assert_eq!(PROBE_ROWS.get(), 1200, "ASK must reach the late match");
        // A component-local residual can also empty the first block
        // before the build starts. The next block must still be probed.
        // The equivalent pushed comparison must restrict the reused scan.
        for filter in ["?y + 0 >= 1100", "?y >= 1100"] {
            let late = format!(
                "{PFX} SELECT ?x WHERE {{
                    ex:l ex:p ?x . {{ ex:r ex:q ?y FILTER({filter}) }} FILTER(?x = ?y)
                }} LIMIT 101"
            );
            PROBE_ROWS.set(0);
            assert_eq!(bag(&g, &late), full[1100..]);
            assert_eq!(PROBE_ROWS.get(), 100);
        }
        let q = q.replace("2200", "0");
        PROBE_ROWS.set(0);
        assert_eq!(query(&g, &format!("{q} LIMIT 1")).unwrap().rows.len(), 1);
        assert_eq!(PROBE_ROWS.get(), CAPPED_SEED_BLOCK);
        CAPPED_PAIRS.set(0);
        let rows = bag(&g, &format!("{q} LIMIT 2 OFFSET 1024"));
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0], rows[1]);
        assert!(rows.iter().all(|row| full.contains(row)));
        assert_eq!(CAPPED_PAIRS.get(), 1026);
    }

    #[test]
    fn capped_exact_recheck_rejects_collisions_and_probes_hard_rows() {
        let g = Graph::load_str(
            r#"@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
               :a :p 1.00000000000000001 . :b :q 1.00000000000000002 .
               :a :f "0.1"^^xsd:float . :b :d 0.1 .
               :a :t "2020-01-01T12:00:00Z"^^xsd:dateTime .
               :b :u "2020-01-01T13:00:00+01:00"^^xsd:dateTime ."#,
            "turtle",
        )
        .unwrap();
        for (p, q, n) in [("p", "q", 0), ("f", "d", 1), ("d", "f", 1), ("t", "u", 1)] {
            let query =
                format!("{PFX} SELECT * WHERE {{ ?a ex:{p} ?x . ?b ex:{q} ?y . FILTER(?x = ?y) }}");
            let expected = assert_on_off_equal(&g, &query);
            assert_eq!(expected.len(), n);
            assert_eq!(
                assert_on_off_equal(&g, &format!("{query} LIMIT 2")),
                expected
            );
        }
    }

    fn directional_literals() -> Graph {
        Graph::load_str(
            r#"@prefix : <http://ex/> .
               :l :p "مرحبا"@ar .
               :ltr :p "مرحبا"@ar--ltr .
               :r :q "مرحبا"@ar--rtl .
               :other :q "مرحبا"@fa--rtl ."#,
            "turtle",
        )
        .unwrap()
    }

    #[test]
    fn capped_ask_ignores_direction_but_compares_language() {
        let g = directional_literals();
        for (right, expected) in [("r", true), ("other", false)] {
            let q = format!("{PFX} ASK {{ ex:l ex:p ?x . ex:{right} ex:q ?y FILTER(?x = ?y) }}");
            let oracle = q.replace("?x = ?y", "!(?x != ?y)");
            assert_eq!(crate::ask(&g, &oracle).unwrap(), expected);
            let before = fired();
            assert_eq!(crate::ask(&g, &q).unwrap(), expected, "{q}");
            assert_eq!(fired(), before + 1);
        }
    }

    #[test]
    fn capped_limit_preserves_directional_bindings() {
        let g = directional_literals();
        for left in ["l", "ltr"] {
            let q = format!(
                "{PFX} SELECT * WHERE {{ ex:{left} ex:p ?x . ?r ex:q ?y FILTER(?y = ?x) }}"
            );
            let expected = assert_declines(&g, &q.replace("?y = ?x", "!(?y != ?x)"));
            assert_eq!(expected.len(), 1);
            let limited = format!("{q} LIMIT 2");
            CAPPED_PAIRS.set(0);
            assert_eq!(bag(&g, &limited), expected, "{limited}");
            assert_eq!(CAPPED_PAIRS.get(), 1, "only the matching language bucket");
            assert_eq!(assert_on_off_equal(&g, &q), expected);
        }
    }

    #[test]
    fn capped_mixed_filter_checks_the_probe_before_building() {
        let g = Graph::load_str(
            "@prefix : <http://ex/> . :l :p 1 . :b :q 1, 2 ; :t 3, 4 .",
            "turtle",
        )
        .unwrap();
        for (predicate, rows, builds) in [
            ("?x < 0", 0, 0),
            ("?x / 0 > 0", 0, 0),
            ("?x > 0", 2, 1),
            ("?z = 4", 1, 1),
            ("?x < 0 || ?z = 4", 1, 1),
        ] {
            let q = format!(
                "{PFX} SELECT * WHERE {{
                    ex:l ex:p ?x . FILTER({predicate})
                    ?b ex:q ?y ; ex:t ?z . FILTER(?x = ?y)
                }} LIMIT 3"
            );
            CAPPED_BUILDS.set(0);
            assert_eq!(assert_on_off_equal(&g, &q).len(), rows, "{q}");
            assert_eq!(CAPPED_BUILDS.get(), builds, "{q}");
        }
    }

    #[test]
    fn capped_empty_components_preserve_the_group_header() {
        let g = Graph::load_str(
            "@prefix : <http://ex/> . :l :else 0 . :other :p 1 . :b :q 1, 2 ; :t 3, 4 .",
            "turtle",
        )
        .unwrap();
        // Even when every constant exists, an empty range or a component
        // filter can leave no probe rows for the ?y × ?z build.
        for (probe, build_filter, plans, builds) in [
            ("ex:l ex:absent ?x", "", 0, 0),
            ("ex:l ex:p ?x", "", 0, 0),
            ("ex:other ex:p ?x FILTER(?x < 0)", "", 0, 0),
            ("ex:other ex:p ?x FILTER(?x + 0 < 0)", "", 1, 0),
            ("ex:other ex:p ?x", "FILTER(?y < 0)", 1, 1),
        ] {
            let q = format!(
                "{PFX} ASK {{
                    {{ {probe} }} {{ ?b ex:q ?y ; ex:t ?z {build_filter} }} FILTER(?x = ?y)
                }}"
            );
            let spargebra::Query::Ask { pattern, .. } =
                spargebra::SparqlParser::new().parse_query(&q).unwrap()
            else {
                unreachable!()
            };
            let mut patterns = Vec::new();
            let mut filters = Vec::new();
            let GraphPattern::Project { inner, .. } = pattern else {
                unreachable!()
            };
            flatten_conjunction(&inner, &mut patterns, &mut filters);
            // Inspect the internal header before SELECT projection can restore it.
            let local = LocalVocab::for_dataset(&g);
            CAPPED_BUILDS.set(0);
            INDEX_BUILDS.set(0);
            let result =
                eval_bgp_binary_capped(&g, &local, &patterns, &filters, 1, CapUse::Slice).unwrap();
            assert!(result.rows.is_empty());
            let names: Vec<_> = result.vars.iter().map(Variable::as_str).collect();
            assert_eq!(names, ["x", "b", "y", "z"]);
            assert_eq!(CAPPED_BUILDS.get(), builds, "{q}");
            assert_eq!(INDEX_BUILDS.get(), 0, "{q}");
            let before = fired();
            assert!(!crate::ask(&g, &q).unwrap());
            assert_eq!(fired(), before + plans, "{q}");
        }
    }

    #[test]
    fn capped_random_slices_are_subbags_of_naive_products() {
        let mut state = 0x2798_u32;
        let mut draw = |n| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 8) as usize % n
        };
        let terms = [
            "1",
            "1.0",
            "2",
            "2.0",
            "0.1",
            "\"0.1\"^^xsd:float",
            "\"s\"",
            "\"s\"@en",
            ":iri",
        ];
        for _ in 0..48 {
            let mut ttl = String::from(
                "@prefix : <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
            );
            for side in ["p", "q"] {
                for i in 0..(1 + draw(12)) {
                    let term = terms[draw(terms.len())];
                    ttl.push_str(&format!(":{side}{i} :{side} {term} ; :n {} .\n", draw(4)));
                }
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let body = "{ ?a ex:p ?x ; ex:n ?i FILTER(?i > 0) } ?b ex:q ?y ; ex:n ?j .
                        FILTER(?y = ?x && ?i + ?j < 5)";
            let q = format!("{PFX} SELECT ?x WHERE {{ {body} }}");
            // Uncapped cross product with the same three-valued predicate.
            let full = assert_declines(&g, &q.replace("?y = ?x", "!(?y != ?x)"));
            assert_eq!(assert_uncapped_join(&g, &q), full);
            let before = fired();
            assert_eq!(
                crate::ask(&g, &format!("{PFX} ASK {{ {body} }}")).unwrap(),
                !full.is_empty()
            );
            assert_eq!(fired(), before + 1);
            for (limit, offset) in [(0, 0), (1 + draw(5), draw(4)), (full.len() + 1, 0)] {
                let rows = bag(&g, &format!("{q} LIMIT {limit} OFFSET {offset}"));
                assert_eq!(rows.len(), limit.min(full.len().saturating_sub(offset)));
                let mut remaining = full.clone();
                for row in rows {
                    let pos = remaining
                        .iter()
                        .position(|r| *r == row)
                        .expect("excess occurrence");
                    remaining.swap_remove(pos);
                }
            }
        }
    }

    #[test]
    fn capped_declines_unsafe_keys_and_armed_budgets() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q =
            format!("{PFX} SELECT * WHERE {{ ?a ex:p ?x . ?b ex:q ?y . FILTER(?x = ?y) }} LIMIT 1");
        assert_eq!(assert_on_off_equal(&g, &q).len(), 1);
        for filter in ["?x = ?y || false", "?x = ?y && STRLEN(?x) > 0"] {
            assert_eq!(assert_declines(&g, &q.replace("?x = ?y", filter)).len(), 1);
        }
        let third = q.replace("FILTER", "?c ex:q ?z . FILTER");
        assert_eq!(assert_declines(&g, &third).len(), 1);
        let bind = format!(
            "{PFX} SELECT * WHERE {{
            {{ ?a ex:p ?x . ?b ex:q ?y . FILTER(?x = ?y) }}
            BIND(IF(?x = \"v\", true, ex:custom(?y)) AS ?ok)
        }} LIMIT 1"
        );
        assert_eq!(assert_declines(&g, &bind).len(), 1);
        for declined in [&third, &bind] {
            let dry = crate::explain(&g, declined).unwrap();
            assert!(dry.contains("cross product"), "{dry}");
            assert!(!dry.contains("component value join"), "{dry}");
        }
        let budget = QueryBudget {
            max_rows: Some(10),
            ..Default::default()
        };
        let before = fired();
        assert_eq!(query_with_budget(&g, &q, &budget).unwrap().rows.len(), 1);
        assert_eq!(fired(), before);
    }

    // ---- q05a-shaped acceptance: two stars glued only by FILTER(?n1 = ?n2) ----
    #[test]
    fn q05a_shape_matches_verbatim_and_independent_oracle() {
        let g = load(concat!(
            "<http://ex/art1> <http://ex/type> <http://ex/Article> .\n",
            "<http://ex/art1> <http://ex/creator> <http://ex/p1> .\n",
            "<http://ex/art2> <http://ex/type> <http://ex/Article> .\n",
            "<http://ex/art2> <http://ex/creator> <http://ex/p2> .\n",
            "<http://ex/p1> <http://ex/name> \"alice\" .\n",
            "<http://ex/p2> <http://ex/name> \"bob\" .\n",
            "<http://ex/inp1> <http://ex/itype> <http://ex/Inproc> .\n",
            "<http://ex/inp1> <http://ex/icreator> <http://ex/q1> .\n",
            "<http://ex/inp2> <http://ex/itype> <http://ex/Inproc> .\n",
            "<http://ex/inp2> <http://ex/icreator> <http://ex/q2> .\n",
            "<http://ex/q1> <http://ex/name> \"alice\" .\n",
            "<http://ex/q2> <http://ex/name> \"carol\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT DISTINCT ?person ?name WHERE {{ \
               ?article ex:type ex:Article . ?article ex:creator ?person . \
               ?person ex:name ?name . \
               ?inproc ex:itype ex:Inproc . ?inproc ex:icreator ?person2 . \
               ?person2 ex:name ?name2 . \
               FILTER(?name = ?name2) }}"
        );
        let on = assert_uncapped_join(&g, &q);
        // Independent oracle: `!(?a != ?b)` has the same three-valued keep-set as
        // `?a = ?b` (error stays error, both eliminate) but is NOT a top-level
        // equality conjunct, so it takes the verbatim path.
        let oracle = assert_declines(&g, &q.replace("FILTER(?name = ?name2)", "FILTER(!(?name != ?name2))"));
        assert_eq!(on, oracle);
        // Exactly one intersecting author.
        assert_eq!(on.len(), 1);
        assert!(on[0].iter().any(|c| c.contains("alice")), "row: {:?}", on[0]);
    }

    // ---- SPARQL `=` is value equality with promotion: "01"^^integer = "1.0"^^decimal ----
    #[test]
    fn numeric_promotion_across_datatypes() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"01\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/a> <http://ex/p> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/b> <http://ex/q> \"1.0E0\"^^<http://www.w3.org/2001/XMLSchema#double> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // "01" pairs with BOTH "1.0"^^decimal and "1.0E0"^^double; "7" with neither.
        assert_eq!(on.len(), 2, "bag: {:?}", on);
        assert!(on.iter().all(|row| row.iter().any(|c| c.contains("01"))), "bag: {:?}", on);
    }

    // ---- incompatible types are a TYPE ERROR (row eliminated), IRI vs literal is false ----
    #[test]
    fn type_error_and_cross_kind_pairs_eliminated() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/a> <http://ex/p> \"x\"^^<http://ex/dtA> .\n",
            "<http://ex/a> <http://ex/p> <http://ex/iri1> .\n",
            "<http://ex/b> <http://ex/q> \"a\" .\n",
            "<http://ex/b> <http://ex/q> \"y\"^^<http://ex/dtB> .\n",
            "<http://ex/b> <http://ex/q> \"x\"^^<http://ex/dtA> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // Only the identical unknown-datatype term pairs (term identity decides);
        // integer-vs-string and dtA-vs-dtB are type errors, IRI-vs-literal is false.
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().all(|c| c.contains("\"x\"") || c.starts_with("?x=") || c.starts_with("?y=")), "bag: {:?}", on);
    }

    // ---- the sq-lr2ii class: high-precision decimals sharing an f64 stay UNEQUAL ----
    #[test]
    fn high_precision_decimal_not_collapsed_through_f64() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"1.00000000000000001\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/a> <http://ex/p> \"9007199254740993\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1.00000000000000002\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/b> <http://ex/q> \"9007199254740992\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1.000000000000000010\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // The hash key collapses all three decimals to one f64 bucket and the two
        // big integers to another — the verbatim FILTER recheck (cmp_decimal_str)
        // must keep ONLY the exact-value pair 1.00000000000000001 = 1.000000000000000010.
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("1.000000000000000010")), "bag: {:?}", on);
    }

    // Raw padded typed lexicals miss both the cache and numeric parser.
    // The Hard fallback must not invent equality to a distinct plain literal.
    #[test]
    fn whitespace_padded_numeric_does_not_pair_with_plain_value() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \" 1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b> <http://ex/q> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert!(on.is_empty(), "bag: {:?}", on);
    }

    // ---- plain literal and explicit ^^xsd:string are the same value ----
    #[test]
    fn plain_literal_equals_xsd_string() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"x\" .\n",
            "<http://ex/b> <http://ex/q> \"x\"^^<http://www.w3.org/2001/XMLSchema#string> .\n",
            "<http://ex/b> <http://ex/q> \"y\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
    }

    // ---- language tags: equal (case-insensitive) tag + value; never a plain string ----
    #[test]
    fn language_tagged_literals() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"x\"@en .\n",
            "<http://ex/a> <http://ex/p> \"z\"@en-GB .\n",
            "<http://ex/b> <http://ex/q> \"x\"@en .\n",
            "<http://ex/b> <http://ex/q> \"x\"@fr .\n",
            "<http://ex/b> <http://ex/q> \"x\" .\n",
            "<http://ex/b> <http://ex/q> \"z\"@EN-GB .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // "x"@en = "x"@en, and "z"@en-GB = "z"@EN-GB (tags compare case-insensitively);
        // @en vs @fr, and lang vs plain, are known-different.
        assert_eq!(on.len(), 2, "bag: {:?}", on);
    }

    // ---- temporals are the Hard class: exact evaluator pairs them ----
    #[test]
    fn temporal_values_pair_exactly() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"2020-01-01T12:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/a> <http://ex/p> \"2020-01-01T09:00:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/b> <http://ex/q> \"2020-01-01T13:00:00+01:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/b> <http://ex/q> \"2020-01-01\"^^<http://www.w3.org/2001/XMLSchema#date> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // 12:00Z = 13:00+01:00 (same instant, different lexicals/ids); the tz-less
        // operand is indeterminate against both (type error), date is cross-family.
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("13:00:00+01:00")), "bag: {:?}", on);
    }

    // ---- xsd:boolean compares by VALUE: "1" = "true" ----
    #[test]
    fn boolean_value_equality() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/b> <http://ex/q> \"1\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/b> <http://ex/q> \"false\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("\"1\"")), "bag: {:?}", on);
    }

    // ---- IRIs join by identity through the id key ----
    #[test]
    fn iri_identity_join() {
        let g = load(concat!(
            "<http://ex/a1> <http://ex/p> <http://ex/t1> .\n",
            "<http://ex/a2> <http://ex/p> <http://ex/t2> .\n",
            "<http://ex/b1> <http://ex/q> <http://ex/t1> .\n",
            "<http://ex/b2> <http://ex/q> <http://ex/t3> .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?s ?t WHERE {{ ?s ex:p ?x . ?t ex:q ?y . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("a1")) && on[0].iter().any(|c| c.contains("b1")), "bag: {:?}", on);
    }

    // ---- a conjunction of equalities: one is the key, the rest recheck residually ----
    #[test]
    fn conjoined_equalities_between_two_components() {
        let g = load(concat!(
            "<http://ex/a1> <http://ex/p> \"k\" .\n<http://ex/a1> <http://ex/r> \"v1\" .\n",
            "<http://ex/a2> <http://ex/p> \"k\" .\n<http://ex/a2> <http://ex/r> \"v2\" .\n",
            "<http://ex/b1> <http://ex/q> \"k\" .\n<http://ex/b1> <http://ex/s> \"v1\" .\n",
            "<http://ex/b2> <http://ex/q> \"k\" .\n<http://ex/b2> <http://ex/s> \"vX\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?a ?b WHERE {{ ?a ex:p ?k1 . ?a ex:r ?v1 . ?b ex:q ?k2 . ?b ex:s ?v2 . \
             FILTER(?k1 = ?k2 && ?v1 = ?v2) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("a1")) && on[0].iter().any(|c| c.contains("b1")), "bag: {:?}", on);
    }

    // ---- three components: two chained by equalities, one cross-products ----
    #[test]
    fn three_components_chain_plus_cartesian() {
        let g = load(concat!(
            "<http://ex/a> <http://ex/p> \"m\" .\n",
            "<http://ex/b> <http://ex/q> \"m\" .\n",
            "<http://ex/b> <http://ex/q> \"n\" .\n",
            "<http://ex/c> <http://ex/r> \"u1\" .\n",
            "<http://ex/c> <http://ex/r> \"u2\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?x ?y ?z WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . \
             <http://ex/c> ex:r ?z . FILTER(?x = ?y) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        // One matching (x, y) pair × two unconnected ?z rows.
        assert_eq!(on.len(), 2, "bag: {:?}", on);
    }

    // ---- component-local filters still apply (and sargable pushdown still runs) ----
    #[test]
    fn component_local_filter_pushdown() {
        let g = load(concat!(
            "<http://ex/a1> <http://ex/p> \"k\" .\n<http://ex/a1> <http://ex/n> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/a2> <http://ex/p> \"k\" .\n<http://ex/a2> <http://ex/n> \"50\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/b1> <http://ex/q> \"k\" .\n",
        ));
        let q = format!(
            "{PFX} SELECT ?a ?b WHERE {{ ?a ex:p ?k1 . ?a ex:n ?n . ?b ex:q ?k2 . \
             FILTER(?n > 10) FILTER(?k1 = ?k2) }}"
        );
        let on = assert_on_off_equal(&g, &q);
        assert_eq!(on.len(), 1, "bag: {:?}", on);
        assert!(on[0].iter().any(|c| c.contains("a2")), "bag: {:?}", on);
    }

    // ---- DECLINE witnesses: each shape must run the verbatim path ----
    #[test]
    fn declines_same_component_equality() {
        let g = load("<http://ex/s> <http://ex/p> \"v\" .\n<http://ex/s> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?a ?b WHERE {{ ?s ex:p ?a . ?s ex:q ?b . FILTER(?a = ?b) }}"
        );
        let out = assert_declines(&g, &q);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn declines_equality_under_disjunction() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . \
             FILTER(?x = ?y || false) }}"
        );
        let out = assert_declines(&g, &q);
        assert_eq!(out.len(), 1, "the disjunction still keeps the row: {:?}", out);
    }

    #[test]
    fn declines_group_with_function_call_filter() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . \
             FILTER(?x = ?y) FILTER(STRLEN(?x) > 0) }}"
        );
        let out = assert_declines(&g, &q);
        assert_eq!(out.len(), 1, "bag: {:?}", out);
    }

    #[test]
    fn declines_when_budget_armed() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let before = fired();
        let r = query_with_budget(&g, &q, &QueryBudget { max_rows: Some(1_000_000), ..Default::default() }).unwrap();
        assert_eq!(fired(), before, "must decline under an armed budget");
        assert_eq!(r.rows.len(), 1);
    }

    // ---- direct unit coverage of the helpers ----
    #[test]
    fn key_of_classifies_term_classes() {
        let g = load(concat!(
            "<http://ex/s> <http://ex/p> \"01\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/s> <http://ex/p> \"1.0\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n",
            "<http://ex/s> <http://ex/p> \"-0.0\"^^<http://www.w3.org/2001/XMLSchema#double> .\n",
            "<http://ex/s> <http://ex/p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/s> <http://ex/p> \"str\" .\n",
            "<http://ex/s> <http://ex/p> \"tag\"@EN .\n",
            "<http://ex/s> <http://ex/p> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/s> <http://ex/p> \"1\"^^<http://www.w3.org/2001/XMLSchema#boolean> .\n",
            "<http://ex/s> <http://ex/p> \"2020-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n",
            "<http://ex/s> <http://ex/p> \" 7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<http://ex/s> <http://ex/p> \"u\"^^<http://ex/unknownDt> .\n",
        ));
        let id_of = |needle: &str| -> Id {
            (1..=g.dict().len() as Id)
                .find(|&i| format!("{}", g.dict().term(i)).contains(needle))
                .unwrap_or_else(|| panic!("term containing {} not interned", needle))
        };
        // Same numeric VALUE, three datatypes/lexicals -> one key (the "01"/"1.0" pair).
        assert_eq!(key_of(&g, id_of("\"01\"")), key_of(&g, id_of("\"1.0\"")));
        // -0.0 folds into +0.0. Small integers like "0" are INLINE ids (never in the
        // dictionary): `numeric_value` decodes them directly, and the keys agree.
        assert_eq!(key_of(&g, id_of("-0.0")), key_of(&g, dict::INLINE_BASE));
        // Strings key by value, language-tagged by (lowercased tag, value).
        assert_eq!(key_of(&g, id_of("\"str\"")), JKey::Str("str".to_string()));
        assert_eq!(key_of(&g, id_of("\"tag\"")), JKey::LangLit("en".to_string(), "tag".to_string()));
        // Well-formed booleans key by value: "true" and "1" agree.
        assert_eq!(key_of(&g, id_of("\"true\"")), JKey::Bool(true));
        assert_eq!(key_of(&g, id_of("\"1\"^^<http://www.w3.org/2001/XMLSchema#boolean>")), JKey::Bool(true));
        // Value-comparable temporals are the Hard class.
        assert_eq!(key_of(&g, id_of("2020-01-01T00:00:00Z")), JKey::Hard);
        // Raw padding is invalid. The exact fallback differs from the
        // ordinary numeric key; term identity remains available through Hard.
        assert_eq!(key_of(&g, id_of("\" 7\"")), JKey::Hard);
        assert_eq!(key_of(&g, dict::INLINE_BASE + 7), JKey::Num(7.0f64.to_bits()));
        assert_ne!(key_of(&g, id_of("\" 7\"")), key_of(&g, dict::INLINE_BASE + 7));
        // Unknown datatype: identity key. IRIs: identity key.
        let uid = id_of("unknownDt");
        assert_eq!(key_of(&g, uid), JKey::Term(uid));
        let iri = id_of("http://ex/p");
        assert_eq!(key_of(&g, iri), JKey::Term(iri));
        // Unbound / local-vocab ids are Hard.
        assert_eq!(key_of(&g, NO_ID), JKey::Hard);
        assert_eq!(key_of(&g, LOCAL_BASE), JKey::Hard);
    }

    #[test]
    fn expr_total_whitelist() {
        let v = |n: &str| Expression::Variable(Variable::new(n).unwrap());
        let eq = Expression::Equal(Box::new(v("a")), Box::new(v("b")));
        assert!(expr_total(&eq));
        assert!(expr_total(&Expression::And(
            Box::new(eq.clone()),
            Box::new(Expression::Bound(Variable::new("c").unwrap()))
        )));
        // Any function call is out (row-nondeterminism / evaluation errors).
        assert!(!expr_total(&Expression::FunctionCall(spargebra::algebra::Function::Str, vec![v("a")])));
        assert!(!expr_total(&Expression::Not(Box::new(Expression::FunctionCall(
            spargebra::algebra::Function::Rand,
            vec![]
        )))));
    }

    #[test]
    fn pattern_components_split_and_merge() {
        let parse = |q: &str| -> Vec<TriplePattern> {
            let query = spargebra::SparqlParser::new().parse_query(q).unwrap();
            let spargebra::Query::Select { pattern, .. } = query else { unreachable!() };
            let mut pats = Vec::new();
            let mut filters = Vec::new();
            flatten_conjunction(&pattern_inner(&pattern), &mut pats, &mut filters);
            pats
        };
        fn pattern_inner(p: &GraphPattern) -> GraphPattern {
            match p {
                GraphPattern::Project { inner, .. } => pattern_inner(inner),
                other => other.clone(),
            }
        }
        // Chain: a-b, b-c share variables -> one component.
        let pats = parse("SELECT * WHERE { ?a <http://ex/p> ?b . ?b <http://ex/q> ?c }");
        let (labels, k) = pattern_components(&pats, |_| false);
        assert_eq!((labels, k), (vec![0, 0], 1));
        // Disjoint pairs -> two components.
        let pats = parse("SELECT * WHERE { ?a <http://ex/p> ?b . ?c <http://ex/q> ?d }");
        let (labels, k) = pattern_components(&pats, |_| false);
        assert_eq!((labels, k), (vec![0, 1], 2));
    }

    #[test]
    fn top_conjuncts_and_var_eq_extraction() {
        let v = |n: &str| Expression::Variable(Variable::new(n).unwrap());
        let eq = |a: &str, b: &str| Expression::Equal(Box::new(v(a)), Box::new(v(b)));
        let e = Expression::And(
            Box::new(Expression::And(Box::new(eq("a", "b")), Box::new(v("c")))),
            Box::new(eq("d", "e")),
        );
        let cs = top_conjuncts(&e);
        assert_eq!(cs.len(), 3);
        assert!(as_var_eq(cs[0]).is_some());
        assert!(as_var_eq(cs[1]).is_none());
        assert!(as_var_eq(cs[2]).is_some());
        // Self-equality and non-variable operands are not join edges.
        assert!(as_var_eq(&eq("a", "a")).is_none());
        let lit = Expression::Equal(Box::new(v("a")), Box::new(Expression::Literal(oxrdf::Literal::new_simple_literal("x"))));
        assert!(as_var_eq(&lit).is_none());
    }

    #[test]
    fn expr_vars_collects_bound_and_nested() {
        let v = |n: &str| Expression::Variable(Variable::new(n).unwrap());
        let e = Expression::And(
            Box::new(Expression::Bound(Variable::new("a").unwrap())),
            Box::new(Expression::In(Box::new(v("b")), vec![v("c")])),
        );
        let mut vs = FxHashSet::default();
        expr_vars(&e, &mut vs);
        let mut names: Vec<&str> = vs.iter().map(|x| x.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, vec!["a", "b", "c"]);
    }
}
