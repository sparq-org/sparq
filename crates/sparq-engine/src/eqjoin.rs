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
//!    `=`-TRUE via term identity → keyed by dictionary id. Keyable numeric
//!    operands use the same rounded image, even for decimals excluded from
//!    the comparison cache. We key on canonicalised `f64` bits (`-0.0` folded into
//!    `+0.0`); `xsd:string` by string value; language-tagged literals by
//!    (lowercased tag, value); well-formed `xsd:boolean` by parsed value. Rows
//!    with no provable key — local-vocab ids, RDF 1.2 triple terms,
//!    value-comparable temporals (`xsd:dateTime`/`dateTimeStamp`/`date`, where
//!    different lexicals can denote one instant), floats, NaN, invalid numeric
//!    lexicals and values beyond arithmetic capacity — fall into a [`JKey::Hard`]
//!    class that is paired by running the EXACT evaluator (`equal_expr`) against
//!    every row of the other side: exactly today's semantics for those rows.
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
//! * No row or byte budget is armed (`budget::working_set_limited()`): those
//!   debits are plan-shaped, so the safe answer is the verbatim plan. A deadline
//!   or cancellation flag alone does not depend on the plan, so it keeps the
//!   join (the join loops poll it), and so do proof-only capacity checks off.
//!   Strict numeric capacity and a temporal year range decline. With the `zk` feature, an armed proof trace
//!   also declines (the recorded FILTER obligation set must cover the full
//!   product-side operand stream, exactly as `columnar_filter` I2 declines).
//!
//! Filters whose variables all live inside ONE component are pushed into that
//! component's evaluation (`eval_flat_conjunctive`, so sargable pushdown still
//! applies); every other filter — including the join equalities — stays residual
//! and runs verbatim after the joins.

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
    static SCANS: std::cell::RefCell<Option<Vec<IdPattern>>> = const { std::cell::RefCell::new(None) };
    pub(super) static PROBE_SCANS: Cell<usize> = const { Cell::new(0) };
    pub(super) static PROBE_ROWS: Cell<usize> = const { Cell::new(0) };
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

pub(super) fn record_probe() {
    FIRED.with(|f| f.set(f.get() + 1));
}

#[cfg(test)]
fn fired() -> u64 {
    FIRED.with(|f| f.get())
}

/// All plans can change the row stream seen by a filter, budget or proof trace.
pub(super) fn eligible(patterns: &[TriplePattern], filters: &[Expression]) -> bool {
    !DISABLED.with(Cell::get)
        && filter_reordering_allowed()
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
    var_comp: FxHashMap<Variable, usize>,
    edges: Vec<(Variable, Variable)>,
}

/// Partition before looking for literal seeds. An equality inside a filter
/// spanning components stays residual, even if one conjunct is local.
pub(crate) fn component_join_plan(
    patterns: &[TriplePattern],
    filters: &[Expression],
) -> Option<ComponentJoin> {
    if patterns.len() < 2 || filters.is_empty() || !eligible(patterns, filters) {
        return None;
    }

    // Connected components of the pattern set (patterns sharing a variable join
    // anyway; only DISCONNECTED components cross-product today).
    let (comp_of_pattern, n_comps) = pattern_components(patterns, |_| false);
    if n_comps < 2 {
        return None;
    }
    let mut comp_vars: Vec<FxHashSet<Variable>> = vec![FxHashSet::default(); n_comps];
    let mut var_comp: FxHashMap<Variable, usize> = FxHashMap::default();
    for (i, tp) in patterns.iter().enumerate() {
        for v in collect_vars(std::slice::from_ref(tp)) {
            var_comp.insert(v.clone(), comp_of_pattern[i]);
            comp_vars[comp_of_pattern[i]].insert(v);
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
    for (tp, ci) in patterns.iter().zip(comp_of_pattern) {
        components[ci].patterns.push(tp.clone());
    }
    let mut residual: Vec<Expression> = Vec::new();
    for f in filters {
        let mut vs = FxHashSet::default();
        expr_vars(f, &mut vs);
        match (0..n_comps).find(|&i| !vs.is_empty() && vs.is_subset(&comp_vars[i])) {
            Some(ci) => components[ci].filters.push(f.clone()),
            None => residual.push(f.clone()),
        }
    }

    Some(ComponentJoin {
        components,
        residual,
        var_comp,
        edges,
    })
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
    }) = component_join_plan(patterns, filters)
    else {
        return Ok(None);
    };
    record_probe();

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
pub(super) fn top_conjuncts(e: &Expression) -> Vec<&Expression> {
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
pub(super) fn as_var_eq(e: &Expression) -> Option<(&Variable, &Variable)> {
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
pub(super) fn expr_vars(e: &Expression, out: &mut FxHashSet<Variable>) {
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
    /// Canonicalised floating image for candidate selection. The residual
    /// FILTER rechecks numeric equality, including decimal collisions.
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
    // A rounded decimal can still select a superset of candidates. This path
    // serves both stored values and constants, and never decides equality.
    if datatype == xsd::DECIMAL.as_str() {
        if let Some(image) = sparq_core::numeric_literal_f64(value, datatype) {
            return numeric_key(image);
        }
    }
    // Leave invalid lexicals, NaN and values beyond capacity to the evaluator.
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

    record_probe();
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

/// Hash-joins two variable-disjoint relations on `left.?lv = right.?rv` under SPARQL
/// VALUE-equality semantics: keyable rows go through an id-free [`JKey`] hash table;
/// [`JKey::Hard`] rows are paired by the exact evaluator against every opposite row
/// (today's semantics for exactly those rows). Emits `left ++ right` rows; the
/// caller's residual FILTER pass performs the exact recheck on every emitted pair.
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
    // Polls the deadline and cancellation flag while the output grows.
    let emit = |rows: &mut Vec<Row>, l: &Row, r: &Row| -> Result<(), String> {
        let mut row = l.clone();
        row.extend_from_slice(r);
        rows.push(row);
        if rows.len().is_multiple_of(4096) {
            budget::check(0)?;
        }
        Ok(())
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
                emit(&mut rows, &left.rows[li], &right.rows[ri as usize])?;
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
        budget::check(0)?;
        let ida = left.rows[li][lc];
        for (ri, rrow) in right.rows.iter().enumerate() {
            if pair_true(ida, rrow[rc])? {
                emit(&mut rows, &left.rows[li], &right.rows[ri])?;
            }
        }
    }
    for (ri, rk) in rkeys.iter().enumerate() {
        if !matches!(rk, JKey::Hard) {
            continue;
        }
        budget::check(0)?;
        let idb = right.rows[ri][rc];
        for (li, lk) in lkeys.iter().enumerate() {
            if matches!(lk, JKey::Hard) {
                continue;
            }
            if pair_true(left.rows[li][lc], idb)? {
                emit(&mut rows, &left.rows[li], &right.rows[ri])?;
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

    fn general_bag(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        set_disabled(true);
        let off = bag(g, q);
        set_disabled(false);
        assert_eq!(fired(), before, "disabled value-join ran: {q}");
        off
    }

    /// The load-bearing differential: the SAME query through the value-join path
    /// (asserting it actually FIRED) and through the verbatim path (kill switch),
    /// which must produce the SAME bag. Returns the bag.
    fn assert_on_off_equal(g: &Graph, q: &str) -> Vec<Vec<String>> {
        let before = fired();
        let on = bag(g, q);
        let after = fired();
        assert!(after > before, "value-join must fire for this shape: {}", q);
        let off = general_bag(g, q);
        assert_eq!(on, off, "value-join result differs from the verbatim path: {}", q);
        on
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
        let on = assert_on_off_equal(&g, &q);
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

    #[test]
    fn fires_under_a_deadline_only_budget() {
        let g = load("<http://ex/a> <http://ex/p> \"v\" .\n<http://ex/b> <http://ex/q> \"v\" .\n");
        let q = format!(
            "{PFX} SELECT ?x ?y WHERE {{ <http://ex/a> ex:p ?x . <http://ex/b> ex:q ?y . FILTER(?x = ?y) }}"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        let before = fired();
        let r = query_with_budget(&g, &q, &QueryBudget { deadline: Some(deadline), ..Default::default() }).unwrap();
        assert!(fired() > before, "a deadline alone must keep the value join");
        assert_eq!(r.rows.len(), 1);
    }

    #[test]
    fn ask_probes_only_accept_checked_witnesses_and_retry_value_aliases() {
        for (a, b, answer, witness) in [
            (r#""Ann""#, r#""Ann""#, true, true),
            ("ex:a", "ex:a", true, true),
            ("1", "1.0", true, false),
            ("1", "2", false, false),
            (r#""NaN"^^xsd:double"#, r#""NaN"^^xsd:double"#, false, false),
        ] {
            let g = Graph::load_str(&format!("{PFX} ex:s ex:p {a} . ex:t ex:q {b} ."), "turtle").unwrap();
            for cmp in ["?a = ?b", "?b = ?a"] {
                let q = format!("{PFX} ASK {{ ?s ex:p ?a . ?t ex:q ?b FILTER({cmp}) }}");
                let (on, scans) = with_scans(|| crate::ask(&g, &q).unwrap());
                assert_eq!(scans.is_empty(), witness, "{q} {a} {b}");
                assert_eq!(on, answer, "{a} {b}");
                assert_on_off_equal(&g, &q);
            }
        }
    }

    #[test]
    fn filtered_probe_checks_selective_joins_before_expanding_pairs() {
        let mut ttl = format!("{PFX} ex:s a ex:Team .");
        for i in 0..200 {
            ttl.push_str(&format!(" ex:s ex:member ex:m{i} ."));
        }
        // Spread unrelated members across smaller teams so the estimated
        // pair expansion fits, even though the selected team is large.
        for i in 0..2000 {
            let team = i / 20;
            ttl.push_str(&format!(" ex:other{i} ex:zip {i} . ex:team{team} ex:member ex:u{i} ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        for members in ["?a, ?b", "?b, ?a"] {
            let body = format!("?s a ex:Team . ?s ex:member {members} . ?a ex:zip ?z FILTER(?a != ?b)");
            for form in ["SELECT ?a ?b", "ASK"] {
                let q = format!("{PFX} {form} WHERE {{ {body} }}");
                PROBE_SCANS.set(0);
                assert!(bag(&g, &q).is_empty());
                let scans = PROBE_SCANS.get();
                // A lookup per member is enough. A lookup per pair repeats the same misses.
                assert!(scans <= 202, "{q}: {scans} scans");
                if members == "?a, ?b" {
                    assert!(scans > 0, "selective probe did not run");
                }
            }
        }
        let g = Graph::load_str(&format!("{ttl} ex:m0 ex:zip 1 ."), "turtle").unwrap();
        let q = format!("{PFX} SELECT ?a ?b WHERE {{
            ?s a ex:Team . ?s ex:member ?a, ?b . ?a ex:zip ?z FILTER(?a != ?b) }}");
        assert_eq!(assert_on_off_equal(&g, &q).len(), 199);
    }

    fn hub(extra: &str) -> Graph {
        let mut ttl = PFX.to_owned();
        for i in 0..250 {
            ttl.push_str(&format!(" ex:hub ex:p ex:n{i} . ex:n{i} ex:p ex:hub ."));
        }
        Graph::load_str(&format!("{ttl} {extra}"), "turtle").unwrap()
    }

    #[test]
    fn filtered_probe_leaves_cycles_to_triejoin() {
        for (extra, triangles) in [("", 0), ("ex:n1 ex:p ex:n2 .", 3)] {
            let g = hub(extra);
            for form in ["ASK", "SELECT *"] {
                let q = format!(
                    "{PFX} {form} WHERE {{
                    ?x ex:p ?y . ?y ex:p ?z . ?z ex:p ?x FILTER(?x != ?z) }}"
                );
                PROBE_SCANS.set(0);
                let rows = bag(&g, &q);
                assert_eq!(PROBE_SCANS.get(), 0, "{q}");
                assert_eq!(rows, general_bag(&g, &q));
                assert_eq!(
                    rows.len(),
                    if form == "ASK" {
                        triangles.min(1)
                    } else {
                        triangles
                    }
                );
            }
        }
    }

    #[test]
    fn filtered_probe_bounds_repeated_lookups_on_skew() {
        let categories: String = (0..1050)
            .map(|i| format!("ex:u{i} ex:category ex:c .\n"))
            .collect();
        let g = hub(&categories);
        let body = "{ ?x ex:p ?y . ?y ex:p ?z . ?z ex:category ?c FILTER(?x != ?z) }";
        for form in ["ASK", "SELECT *"] {
            let q = format!("{PFX} {form} WHERE {body}");
            PROBE_SCANS.set(0);
            let before = fired();
            assert!(bag(&g, &q).is_empty());
            let scans = PROBE_SCANS.get();
            // An equally large second edge range already rules out binds.
            assert_eq!(scans, 0, "{q}");
            assert_eq!(fired(), before);
        }
        let g = hub(&format!("{categories} ex:n0 ex:category ex:c ."));
        let q = format!("{PFX} SELECT * WHERE {body}");
        let rows = assert_declines(&g, &q);
        assert_eq!(rows.len(), 249);
        assert_eq!(rows, general_bag(&g, &q));
    }

    fn matching_values(count: usize, extra: &str) -> Graph {
        let data: String = (0..count)
            .map(|i| format!("ex:s{i} ex:before ex:v{i} ; ex:after ex:v{i} .\n"))
            .collect();
        Graph::load_str(&format!("{PFX} {data} {extra}"), "turtle").unwrap()
    }

    #[test]
    fn filtered_probe_prices_balanced_fanout_before_scanning() {
        // Full range, affordable candidates but unaffordable seeks plus
        // candidates, global row cap, and a selective subset.
        for (groups, fanout, probe) in [
            (960, 64, false),
            (900, 64, false),
            (510, 128, false),
            (96, 64, true),
        ] {
            let members = (0..fanout)
                .map(|j| format!("ex:m{j}"))
                .collect::<Vec<_>>()
                .join(", ");
            let mut ttl = PFX.to_owned();
            for i in 0..960 {
                ttl.push_str(&format!(" ex:g{i} ex:member {members} ."));
                if i < groups {
                    ttl.push_str(&format!(" ex:g{i} a ex:Group ."));
                }
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            let q = format!(
                "{PFX} SELECT DISTINCT ?s WHERE {{ ?s a ex:Group ; ex:member ?m FILTER(?s != ?m) }}"
            );
            PROBE_SCANS.set(0);
            let rows = bag(&g, &q);
            let scans = PROBE_SCANS.get();
            assert_eq!(rows.len(), groups);
            assert_eq!(rows, general_bag(&g, &q));
            assert_eq!(
                scans,
                if probe { groups + 1 } else { 0 },
                "{groups} x {fanout}"
            );
        }
    }

    #[test]
    fn filtered_probe_defers_comparable_ranges_to_regular_joins() {
        let deletes: String = (0..4096)
            .map(|i| format!("<urn:s{i}> <urn:extra> <urn:unused> .\n"))
            .collect();
        let mut updated = matching_values(1024, &deletes);
        updated.apply_delta_nquads("", &deletes).unwrap();
        assert!(updated.store().has_overlay());
        for g in [
            matching_values(1024, ""),
            matching_values(1024, "").into_compressed(),
            updated,
        ] {
            for form in ["ASK", "SELECT ?s"] {
                let q = format!(
                    "{PFX} {form} WHERE {{ ?s ex:before ?a ; ex:after ?b FILTER(?a != ?b) }}"
                );
                let (expected, scans) = with_scans(|| general_bag(&g, &q));
                assert!(expected.is_empty());
                assert_eq!(scans.len(), 2);
                PROBE_SCANS.set(0);
                let (actual, regular) = with_scans(|| bag(&g, &q));
                assert_eq!(actual, expected);
                assert_eq!(PROBE_SCANS.get(), 0, "{q}");
                assert_eq!(regular, scans, "{q}");
            }
        }
    }

    fn assert_grouped_bind(g: &Graph, q: &str, rows: usize, scans: usize) {
        let expected = general_bag(g, q);
        assert_eq!(expected.len(), rows, "{q}");
        bind_join_run_grouping::take_observed();
        PROBE_SCANS.set(0);
        assert_eq!(bag(g, q), expected, "{q}");
        assert_eq!(PROBE_SCANS.get(), 0, "{q}");
        assert_eq!(bind_join_run_grouping::take_observed().1, scans, "{q}");
    }

    #[test]
    fn filtered_probe_keeps_ordered_bind_range_for_sparse_matches() {
        let mut ttl = format!("{PFX} ex:k0 ex:ref ex:k0 .");
        for i in 0..32 {
            ttl.push_str(&format!(" ex:k{i} a ex:Item ."));
        }
        for i in 0..1024 {
            ttl.push_str(&format!(" ex:x{i} ex:ref ex:u{i} ; ex:tag ex:t ."));
        }
        for hits in [0, 1] {
            if hits == 1 {
                ttl.push_str(" ex:x0 ex:ref ex:k31 .");
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            for form in ["SELECT DISTINCT ?k", "ASK"] {
                let q = format!(
                    "{PFX} {form} WHERE {{ ?k a ex:Item . ?x ex:ref ?k FILTER(?k != ?x) }}"
                );
                // One bound lookup, then the predicate range in the same order.
                assert_grouped_bind(&g, &q, hits, 2);

                // The seed is in the middle. Only the reference pattern
                // connects to it, and each match then needs a tag lookup.
                let q = format!(
                    "{PFX} {form} WHERE {{ ?x ex:tag ?t . ?k a ex:Item .
                    ?x ex:ref ?k FILTER(?k != ?x) }}"
                );
                #[cfg(feature = "dp-planner")]
                if form != "ASK" {
                    // A bushy SELECT would scan the whole relation.
                    assert_eq!(assert_on_off_equal(&g, &q).len(), hits);
                    continue;
                }
                assert_grouped_bind(&g, &q, hits, 3 + hits);
            }
        }
    }

    #[test]
    fn filtered_probe_keeps_ordered_bind_after_member_expansion() {
        let mut ttl = format!("{PFX} ex:team ex:id \"chosen\" ; ex:lead ex:m0 .");
        for i in 0..32 {
            ttl.push_str(&format!(" ex:team ex:member ex:m{i} . ex:m{i} ex:in ex:team ."));
        }
        for i in 0..1024 {
            ttl.push_str(&format!(" ex:t{i} ex:member ex:u{i} ; ex:lead ex:u{i} ."));
        }
        for hits in [0, 1] {
            if hits == 1 {
                ttl.push_str(" ex:other ex:lead ex:m31 .");
            }
            let g = Graph::load_str(&ttl, "turtle").unwrap();
            for form in ["ASK", "SELECT ?other"] {
                let check = || {
                    // The variable predicate estimates just one row. Both
                    // expansions need one lookup, then an ordered lead range.
                    for members in ["?team ex:member ?m", "?m ?role ?team"] {
                        let q = format!(
                            "{PFX} {form} WHERE {{ ?team ex:id \"chosen\" . {members} .
                            ?other ex:lead ?m FILTER(?team != ?other) }}"
                        );
                        assert_grouped_bind(&g, &q, hits, 3);
                    }
                };
                #[cfg(feature = "dp-planner")]
                if form != "ASK" {
                    crate::without_dp_planner(check);
                    continue;
                }
                check();
            }
        }
    }

    #[test]
    fn filtered_probe_keeps_repeated_bind_keys_grouped_on_compressed_indexes() {
        let mut ttl = PFX.to_owned();
        for i in 0..64 {
            ttl.push_str(&format!(" ex:s{i} ex:parent ex:k{} .", i % 4));
            ttl.push_str(&format!(" ex:k{} ex:p{i} ex:group .", i % 4));
        }
        for i in 0..1024 {
            ttl.push_str(&format!(" ex:k{i} ex:name \"{i}\" ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap().into_compressed();
        // The variable predicate has no distinct-key statistic.
        for seed in ["?s ex:parent ?k", "?k ?p ex:group"] {
            for (form, rows) in [
                ("SELECT DISTINCT ?k", 3),
                ("SELECT ?k ?name", 48),
                ("ASK", 1),
            ] {
                let q = format!(
                    "{PFX} {form} WHERE {{ {seed} . ?k ex:name ?name FILTER(?k != ex:k0) }}"
                );
                // Each distinct parent is decoded once, before the residual filter.
                assert_grouped_bind(&g, &q, rows, 4);
            }
        }
    }

    #[test]
    fn filtered_union_declines_scan_the_prefix_once() {
        let mut ttl = format!("{PFX} ex:s0 ex:issued 1 ; ex:owner ex:a .");
        for i in 0..32 {
            ttl.push_str(&format!(" ex:s{i} a ex:Item ."));
        }
        for i in 0..512 {
            ttl.push_str(&format!(" ex:u{i} ex:issued 1 ."));
        }
        // After substitution the two ranges are comparable, so a filtered
        // arm passes the shape check but declines at planning time.
        for i in 0..16 {
            ttl.push_str(&format!(" ex:s0 ex:link ex:m{i} . ex:m{i} ex:name {i} ."));
        }
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        let plain = "?s ex:owner ?m";
        let filtered = "?s ex:link ?m . ?m ex:name ?n FILTER(?s != ?m)";
        let item = iri_id(&g, "http://ex/Item");
        let link = iri_id(&g, "http://ex/link");
        for (l, r) in [
            (plain, plain),
            (filtered, plain),
            (plain, filtered),
            (filtered, filtered),
        ] {
            for form in ["ASK", "SELECT ?s ?m"] {
                let q = format!(
                    "{PFX} {form} WHERE {{ ?s a ex:Item ; ex:issued 1 .
                    {{ {l} }} UNION {{ {r} }} }}"
                );
                let expected = general_bag(&g, &q);
                assert!(!expected.is_empty());
                if form == "ASK" && (l == plain || r == plain) {
                    let parsed = spargebra::SparqlParser::new().parse_query(&q).unwrap();
                    let spargebra::Query::Ask { pattern, .. } = parsed else {
                        unreachable!()
                    };
                    let mut local = LocalVocab::for_dataset(&g);
                    let (probe, scans) = with_scans(|| {
                        filter_probe::try_root(&g, &mut local, &pattern, true).unwrap()
                    });
                    assert!(probe.is_none() && scans.is_empty(), "{q}");
                }
                bind_join_run_grouping::take_observed();
                PROBE_SCANS.set(0);
                let (actual, scans) = with_scans(|| assert_declines(&g, &q));
                assert_eq!(actual, expected, "{q}");
                assert_eq!(PROBE_SCANS.get(), 0, "{q}");
                assert_eq!(bind_join_run_grouping::take_observed().1, 32, "{q}");
                let seeds = scans.iter().filter(|p| p[2] == Some(item)).count();
                assert_eq!(seeds, 1, "{q}");
                // A cost decline must still use the substituted subject.
                assert!(
                    scans.iter().all(|p| p[1] != Some(link) || p[0].is_some()),
                    "{q}"
                );
            }
        }
    }

    #[test]
    fn filtered_union_reuses_empty_and_non_iri_prefixes() {
        let g = Graph::load_str(
            &format!("{PFX} _:a ex:tag ex:start ; ex:link ex:m . ex:m ex:name 1 ."),
            "turtle",
        )
        .unwrap();
        let arm = "?s ex:link ?m . ?m ex:name ?n FILTER(?s != ?m)";
        let tag = iri_id(&g, "http://ex/tag");
        for (key, count) in [("ex:start", 2), ("ex:m", 0)] {
            let q = format!(
                "{PFX} SELECT ?s ?n WHERE {{ ?s ex:tag {key} . {{ {arm} }} UNION {{ {arm} }} }}"
            );
            let (rows, scans) = with_scans(|| assert_declines(&g, &q));
            assert_eq!(rows, general_bag(&g, &q));
            assert_eq!(rows.len(), count);
            assert_eq!(scans.iter().filter(|p| p[1] == Some(tag)).count(), 1);
        }
    }

    #[test]
    fn filtered_union_ask_probes_iris_before_falling_back_on_mixed_keys() {
        for (owner, expected) in [
            ("ex:a", true),
            ("_:b", true),
            ("\"c\"", true),
            ("ex:d", false),
        ] {
            let g = Graph::load_str(
                &format!(
                    "{PFX} ex:start ex:owner _:b, ex:a, \"c\" ; a ex:A, ex:B .
                    ex:other ex:owner {owner} ; a ex:A ."
                ),
                "turtle",
            )
            .unwrap();
            let body = "ex:start ex:owner ?key .
                { ?s ex:owner ?key ; a ex:A FILTER(?s != ex:start) } UNION
                { ?s ex:owner ?key ; a ex:B FILTER(?s != ex:start) }";
            let q = format!("{PFX} ASK {{ {body} }}");
            PROBE_SCANS.set(0);
            let (actual, scans) = with_scans(|| bag(&g, &q));
            assert_eq!(!actual.is_empty(), expected, "{owner}");
            assert_eq!(actual, general_bag(&g, &q), "{owner}");
            assert!(PROBE_SCANS.get() > 0, "skipped IRI probe for {owner}");
            let start = iri_id(&g, "http://ex/start");
            assert_eq!(scans.iter().filter(|p| p[0] == Some(start)).count(), 1);
            if owner == "ex:a" {
                assert_eq!(scans.len(), 1, "scanned beyond the prefix: {scans:?}");
            }
            let select = format!("{PFX} SELECT ?key WHERE {{ {body} }}");
            assert_eq!(bag(&g, &select), general_bag(&g, &select));

            // BOUND on the shared key prevents substitution altogether.
            // Both the deferred rows and the IRI must survive this decline.
            let q = q.replace("?s != ex:start", "BOUND(?key) && ?s != ex:start");
            let (rows, scans) = with_scans(|| assert_declines(&g, &q));
            assert_eq!(rows, actual, "{owner}");
            assert_eq!(scans.iter().filter(|p| p[0] == Some(start)).count(), 1);
        }
    }

    #[test]
    fn mixed_ask_decline_keeps_a_leading_iri_bound() {
        let mut docs = String::new();
        // Each bound range drives an ordered bind join, so neither arm
        // uses a filtered probe. Only the topic arm can have a witness.
        for i in 0..64 {
            docs.push_str(&format!(
                " ex:d{i} ex:topic ex:t{t} ; ex:tag ex:t{t} . ex:me ex:wrote ex:d{i} .",
                t = i / 2
            ));
        }
        let topic = "?d ex:topic ?t . ?a ex:wrote ?d FILTER(?a != ex:me)";
        let tag = "?d ex:tag ?t . ?a ex:wrote ?d FILTER(?a != ex:me)";
        for (keys, witness) in [
            ("ex:t0, 10", "ex:t0"),
            ("ex:t0, 10", "10"),
            ("ex:t0, 10", "ex:t1"),
            ("_:b, ex:t0", "ex:t0"),
        ] {
            let data = format!(
                "{PFX} ex:me ex:category {keys} . {docs} ex:other ex:wrote ex:x . ex:x ex:topic {witness} ."
            );
            let g = Graph::load_str(&data, "turtle").unwrap();
            for (l, r) in [(topic, tag), (tag, topic)] {
                let q = format!("{PFX} ASK {{ ex:me ex:category ?t . {{ {l} }} UNION {{ {r} }} }}");
                let (expected, ordinary) = with_scans(|| general_bag(&g, &q));
                assert_eq!(expected.is_empty(), witness == "ex:t1");
                let (actual, scans) = with_scans(|| assert_declines(&g, &q));
                assert_eq!(actual, expected, "{q} {keys} {witness}");
                let key = iri_id(&g, "http://ex/t0");
                let bound = scans.iter().filter(|p| p[2] == Some(key)).count();
                if keys == "_:b, ex:t0" {
                    // Deferring the blank node must not promote a later IRI.
                    assert_eq!(bound, 0);
                } else if witness == "ex:t0" {
                    assert_eq!(scans, ordinary, "{q}");
                    assert_eq!(bound, 2);
                }
            }
        }
    }

    #[test]
    fn mixed_ask_decline_keeps_the_shared_key_for_ordinary_joins() {
        const N: usize = 64;
        let mut ttl = format!(
            "{PFX} ex:start ex:interest ex:rare, \"misc\", ex:popular, 10 ;
                ex:likes ex:popular, 10 . ex:other a ex:Expert ."
        );
        for i in 0..N {
            ttl.push_str(&format!(
                " ex:x{i} ex:topic ex:popular . ex:s{i} ex:topic ex:t{i} . ex:e{i} a ex:Expert ."
            ));
        }
        let topic = "?x ex:topic ?k . ?y ex:topic ?k . ?y a ex:Expert FILTER(?x != ?y)";
        let category = "?y ex:category ?k ; a ex:Expert FILTER(?y != ex:start)";
        // With no category predicate both arms decline. A category miss
        // alone cannot rule out the IRI whose topic arm declined.
        for (suffix, extra, hit) in [
            ("", "", false),
            ("", " ex:x0 ex:category ex:popular .", false),
            ("", " ex:x0 a ex:Expert . ex:s0 ex:category ex:rare .", true),
            ("", " ex:other ex:category \"misc\" .", true),
            // The joined prefix starts with the popular IRI. Binding it
            // separately would disconnect the two topic scans.
            ("; ex:likes ?k", "", false),
            ("; ex:likes ?k", " ex:other ex:category 10 .", true),
        ] {
            let g = Graph::load_str(&format!("{ttl}{extra}"), "turtle").unwrap();
            let check = |(left, right)| {
                let q = format!(
                    "{PFX} ASK {{ ex:start ex:interest ?k {suffix} .
                    {{ {left} }} UNION {{ {right} }} }}"
                );
                let expected = general_bag(&g, &q);
                assert_eq!(!expected.is_empty(), hit, "{extra}");
                PEAK_ROWS.set(0);
                let (rows, scans) = with_scans(|| bag(&g, &q));
                assert_eq!(rows, expected, "{extra}");
                let peak = PEAK_ROWS.get();
                assert!((1..=2 * N).contains(&peak), "{q} {extra}: peak {peak}");
                let interest = iri_id(&g, "http://ex/interest");
                assert_eq!(scans.iter().filter(|p| p[1] == Some(interest)).count(), 1);
            };
            #[cfg(feature = "dp-planner")]
            let check = |arms| crate::without_dp_planner(|| check(arms));
            check((topic, category));
            check((category, topic));
        }
    }

    #[test]
    fn filtered_union_probes_one_arm_when_the_other_declines() {
        let g = Graph::load_str(
            &format!("{PFX} ex:s ex:tag ex:start ; ex:link ex:m . ex:m ex:name 1 ."),
            "turtle",
        )
        .unwrap();
        let ordinary = "?s ex:link ?m . ?m ex:name ?n FILTER(!sameTerm(?s, ?m))";
        for (filter, count) in [("?s != ?m", 2), ("?m != ?m", 1)] {
            let probe = format!("?s ex:link ?m . ?m ex:name ?n FILTER({filter})");
            for (l, r) in [(ordinary, probe.as_str()), (probe.as_str(), ordinary)] {
                let body = format!("?s ex:tag ex:start . {{ {l} }} UNION {{ {r} }}");
                let q = format!("{PFX} ASK {{ {body} }}");
                let (rows, scans) = with_scans(|| bag(&g, &q));
                assert_eq!(rows, general_bag(&g, &q));
                assert_eq!(rows.len(), 1);
                // Only the prefix is scanned when the probe succeeds.
                assert_eq!(scans.len() == 1, count == 2, "{q}: {scans:?}");
                let q = format!("{PFX} SELECT ?n WHERE {{ {body} }}");
                assert_eq!(assert_on_off_equal(&g, &q).len(), count);
            }
        }
    }

    #[test]
    fn filtered_probe_keeps_groups_before_an_empty_union_arm() {
        let mut ttl = format!("{PFX} ex:boss ex:name \"0_0\" .");
        for i in 0..40 {
            ttl.push_str(&format!(" ex:t{i} ex:tag ex:team ; ex:admin ex:boss ."));
            for j in 0..25 {
                ttl.push_str(&format!(
                    " ex:t{i} ex:member ex:m{i}_{j} . ex:m{i}_{j} ex:name \"{i}_{j}\" ."
                ));
            }
        }
        // Use the actual dictionary order, which can differ from input order.
        let mut g = Graph::load_str(&ttl, "turtle").unwrap();
        let prefix = format!("{PFX} SELECT ?s WHERE {{ ?s ex:tag ex:team }}");
        let last = query(&g, &prefix).unwrap().rows.pop().unwrap();
        let team = last[0].as_ref().unwrap();
        g.apply_delta_nquads("", &format!("{team} <http://ex/admin> <http://ex/boss> ."))
            .unwrap();
        g.compact().unwrap();
        assert_eq!(query(&g, &prefix).unwrap().rows.last(), Some(&last));
        let (_, prefix_scans) = with_scans(|| bag(&g, &prefix));
        for (left, right) in [("member", "admin"), ("admin", "member")] {
            for (form, count) in [("SELECT DISTINCT ?n", 1000), ("SELECT ?n", 1039)] {
                let q = format!(
                    "{PFX} {form} WHERE {{ ?s ex:tag ex:team .
                    {{ ?s ex:{left} ?m . ?m ex:name ?n FILTER(?s != ?m) }} UNION
                    {{ ?s ex:{right} ?m . ?m ex:name ?n FILTER(?s != ?m) }} }}"
                );
                PROBE_SCANS.set(0);
                let (actual, scans) = with_scans(|| bag(&g, &q));
                assert_eq!(actual.len(), count);
                assert_eq!(actual, general_bag(&g, &q));
                assert_eq!(scans, prefix_scans, "replayed a group: {q}");
                assert_eq!(PROBE_SCANS.get(), 40 * 2 + 1039, "{q}");
            }
        }

        // One unrelated alias keeps the estimated expansion selective.
        // First exhaust the lookup allowance on the last admin's aliases.
        // Then make that group's driver too large to admit in the first place.
        let aliases: String = (0..100)
            .map(|i| format!("<urn:last> <http://ex/alias> <urn:n{i}> .\n"))
            .collect();
        g.apply_delta_nquads(
            &format!("{aliases}<urn:unrelated> <http://ex/alias> <urn:n0> .\n\
                      {team} <http://ex/admin> <urn:last> ."),
            "",
        )
        .unwrap();
        let q = format!(
            "{PFX} SELECT ?n WHERE {{ ?s ex:tag ex:team .
            {{ ?s ex:member ?m . ?m ex:name ?n FILTER(?s != ?m) }} UNION
            {{ ?s ex:admin ?m . ?m ex:alias ?n FILTER(?s != ?m) }} }}"
        );
        for declined in [false, true] {
            if declined {
                let more: String = (0..15)
                    .map(|i| format!("{team} <http://ex/admin> <urn:other{i}> .\n"))
                    .collect();
                g.apply_delta_nquads(&more, "").unwrap();
            }
            g.compact().unwrap();
            let (actual, scans) = with_scans(|| bag(&g, &q));
            assert_eq!(actual.len(), 1100);
            assert_eq!(actual, general_bag(&g, &q));
            let scans_of = |p| {
                let id = iri_id(&g, p);
                scans.iter().filter(|scan| scan[1] == Some(id)).count()
            };
            assert_eq!(scans_of("http://ex/tag"), 1);
            assert_eq!(scans_of("http://ex/admin"), 1);
            // A decline at either stage must leave the sibling probe intact.
            assert_eq!(scans_of("http://ex/member"), 0);
        }
    }

    #[test]
    fn filtered_probe_bounds_work_across_skew_and_updates() {
        for (drivers, fanout) in [(12, 2), (24, 4), (48, 32), (96, 64)] {
            let mut ttl = PFX.to_owned();
            // Keep first keys unique so the probe runs. Concentrate the
            // expansion on fewer hubs as their individual fan-out grows.
            for i in 0..drivers {
                ttl.push_str(&format!(" ex:s{i} ex:link ex:hub{i} ."));
            }
            for i in 0..drivers * fanout.min(4) {
                ttl.push_str(&format!(
                    " ex:hub{} ex:edge ex:m{} .",
                    i / fanout,
                    i % fanout
                ));
            }
            for i in 0..drivers * 16 {
                ttl.push_str(&format!(" ex:u{i} ex:edge ex:v{i} ; ex:name ex:n{i} ."));
            }
            let mut g = Graph::load_str(&ttl, "turtle").unwrap();
            for (changed, overlay) in [(false, false), (true, true), (true, false)] {
                if overlay {
                    let deletes: String = (0..drivers * 4)
                        .map(|i| format!("<http://ex/u{i}> <http://ex/name> <http://ex/n{i}> .\n"))
                        .collect();
                    g.apply_delta_nquads("<http://ex/m0> <http://ex/name> <urn:match> .", &deletes)
                        .unwrap();
                } else if changed {
                    g.compact().unwrap();
                }
                assert_eq!(g.store().has_overlay(), overlay);
                for form in ["SELECT ?s ?m ?n", "ASK"] {
                    let q = format!(
                        "{PFX} {form} WHERE {{
                        ?s ex:link ?x . ?x ex:edge ?m . ?m ex:name ?n FILTER(?s != ?m) }}"
                    );
                    let (expected, regular) = with_scans(|| general_bag(&g, &q));
                    PROBE_SCANS.set(0);
                    PROBE_ROWS.set(0);
                    let (rows, fallback) = with_scans(|| bag(&g, &q));
                    assert_eq!(rows, expected, "{drivers} {fanout} {changed} {form}");
                    assert_eq!(rows.is_empty(), !changed);
                    let probes = PROBE_SCANS.get();
                    if overlay || !fallback.is_empty() {
                        assert_eq!(fallback, regular, "must use the ordinary plan");
                    }
                    if overlay {
                        assert_eq!(probes, 0);
                    } else {
                        // The three predicate ranges partition the graph. Even
                        // empty seeks must fit within one scan of these inputs.
                        assert!(probes > 0);
                        let work = (probes - 1) * 8 + PROBE_ROWS.get();
                        assert!(work <= g.store().len(), "{drivers} {fanout}: {work}");
                        // Count only full range scans in the reference plan.
                        // Ignoring its bind joins gives a lower bound on work.
                        let scan_rows = |scans: &[IdPattern]| {
                            scans.iter().map(|p| g.store().estimate(p)).sum::<usize>()
                        };
                        assert!(work + scan_rows(&fallback) <= 3 * scan_rows(&regular));
                    }
                }
            }
        }
    }

    #[test]
    fn filtered_probe_exhaustive_ask_miss_skips_general_scans() {
        let extra: String = (0..9000)
            .map(|i| format!(" ex:u{i} ex:after ex:v{i} ."))
            .collect();
        let g = matching_values(1024, &extra);
        let q = format!("{PFX} ASK {{ ?s ex:before ?a ; ex:after ?b FILTER(?a != ?b) }}");
        PROBE_SCANS.set(0);
        let (answer, general) = with_scans(|| crate::ask(&g, &q).unwrap());
        assert!(!answer);
        assert!(PROBE_SCANS.get() > 0);
        assert!(general.is_empty(), "repeated scans: {general:?}");
        assert!(assert_on_off_equal(&g, &q).is_empty());
    }

    #[test]
    fn filtered_probe_ask_miss_checks_both_arms_and_all_prefixes() {
        for hit in ["ex:a", "ex:b", "ex:c"] {
            let g = Graph::load_str(
                &format!(
                    "{PFX} ex:a ex:tag ex:start ; ex:link ex:a ; ex:p 1 ; ex:q 1.0 .
                    ex:b ex:tag ex:start ; ex:link ex:b ; ex:p 2 ; ex:q 2 .
                    {hit} ex:q 3 ."
                ),
                "turtle",
            )
            .unwrap();
            let miss = "?s ex:link ?x . ?x ex:p ?a ; ex:p ?b FILTER(?a != ?b)";
            let test = "?s ex:link ?x . ?x ex:p ?a ; ex:q ?b FILTER(?a != ?b)";
            for (left, right) in [(miss, test), (test, miss)] {
                let q = format!(
                    "{PFX} ASK {{ ?s ex:tag ex:start .
                    {{ {left} }} UNION {{ {right} }} }}"
                );
                assert_eq!(assert_on_off_equal(&g, &q).is_empty(), hit == "ex:c", "{q}");
            }
        }
        // Neither arm order can turn an inconclusive identity probe into a
        // negative answer. Only value comparison finds the numeric alias.
        let g = Graph::load_str(
            &format!("{PFX} ex:s ex:tag ex:start ; ex:link ex:x . ex:x ex:p 1 ; ex:q 1.0 ."),
            "turtle",
        )
        .unwrap();
        for (a, b) in [("=", "!="), ("!=", "=")] {
            let q = format!(
                "{PFX} ASK {{ ?s ex:tag ex:start .
                {{ ?s ex:link ?x . ?x ex:p ?a ; ex:q ?b FILTER(?a {a} ?b) }} UNION
                {{ ?s ex:link ?x . ?x ex:p ?a ; ex:q ?b FILTER(?a {b} ?b) }} }}"
            );
            PROBE_SCANS.set(0);
            assert!(crate::ask(&g, &q).unwrap());
            assert!(PROBE_SCANS.get() > 0);
        }
    }

    #[test]
    fn filtered_probe_finds_large_seed_equality_witness() {
        let g = matching_values(4096, "");
        for subject in ["?s", "?t"] {
            let q =
                format!("{PFX} ASK {{ ?s ex:before ?a . {subject} ex:after ?b FILTER(?a = ?b) }}");
            PROBE_SCANS.set(0);
            let (answer, general) = with_scans(|| crate::ask(&g, &q).unwrap());
            assert!(answer);
            assert_eq!(PROBE_SCANS.get(), 2, "{q}");
            assert!(general.is_empty(), "{q}: {general:?}");
        }
    }

    #[test]
    fn filtered_probe_bounds_unsuccessful_equality_lookups() {
        let mut ttl = PFX.to_owned();
        for i in 0..4096 {
            ttl.push_str(&format!(" ex:s{i} ex:before ex:x{i} ; ex:after ex:y{i} ."));
        }
        for (extra, expected) in [("", false), (" ex:last ex:before 1 ; ex:after 1.0 .", true)] {
            let g = Graph::load_str(&format!("{ttl}{extra}"), "turtle").unwrap();
            for subject in ["?s", "?t"] {
                let q = format!("{PFX} ASK {{ ?s ex:before ?a . {subject} ex:after ?b FILTER(?a = ?b) }}");
                PROBE_SCANS.set(0);
                assert_eq!(crate::ask(&g, &q).unwrap(), expected, "{q}");
                let scans = PROBE_SCANS.get();
                assert!(scans <= 128, "{q}: {scans} speculative scans");
            }
        }
    }

    #[cfg(feature = "id-filter-fastpath")]
    #[test]
    fn filtered_probe_triple_terms_agree_with_ask_and_limit() {
        for (object, equal, different) in [
            ("1.0", true, false),
            ("2", false, true),
            (r#""one""#, false, false),
        ] {
            let g = Graph::load_str(
                &format!("{PFX} ex:s ex:p <<( ex:x ex:r 1 )>> ; ex:q <<( ex:x ex:r {object} )>> ."),
                "turtle",
            ).unwrap();
            for (op, expected) in [("!=", different), ("=", equal)] {
                let body = format!("{{ ?s ex:p ?a ; ex:q ?b FILTER(?a {op} ?b) }}");
                let q = format!("{PFX} SELECT ?s WHERE {body}");
                let rows = if op == "!=" {
                    assert_on_off_equal(&g, &q)
                } else {
                    bag(&g, &q)
                };
                assert_eq!(rows.len(), usize::from(expected), "{object}: {q}");
                assert_eq!(bag(&g, &format!("{q} LIMIT 1")), rows);
                assert_eq!(crate::ask(&g, &format!("{PFX} ASK {body}")).unwrap(), expected);
            }
        }
    }

    #[test]
    fn filtered_union_probes_preserve_bags_scope_and_projection() {
        // Keep both arms selective even after estimating the longer chain.
        let unrelated: String = (0..100)
            .map(|i| format!(" ex:u{i} ex:p ex:v{i} . ex:v{i} ex:name {i} ."))
            .collect();
        let g = Graph::load_str(
            &format!(r#"{PFX} {unrelated}
                ex:a ex:tag ex:start . ex:b ex:tag ex:start .
                ex:x ex:p ex:a, ex:b, ex:c . ex:y ex:p ex:a, ex:c .
                ex:c ex:name "C", "See" . ex:b ex:name "B" ."#),
            "turtle",
        )
        .unwrap();
        let arm = "?d ex:p ?s, ?v . ?v ex:name ?n FILTER(?s != ?v)";
        let chain = "?d ex:p ?s, ?v . ?e ex:p ?v, ?w . ?w ex:name ?n
                     FILTER(?s != ?v && ?d != ?e && ?w != ?v && ?w != ?s)";
        for (l, r) in [(arm, arm), (chain, arm), (arm, chain)] {
            let body = format!("?s ex:tag ex:start . {{ {l} }} UNION {{ {r} }}");
            for form in ["SELECT ?n", "SELECT DISTINCT ?n", "SELECT ?d ?v ?e ?w ?n", "ASK"] {
                let q = format!("{PFX} {form} WHERE {{ {body} }}");
                let rows = assert_on_off_equal(&g, &q);
                assert!(!rows.is_empty(), "{q}");
                if form == "SELECT ?n" && l == r {
                    assert_eq!(rows.len(), 14);
                }
            }
        }
        // A missing witness on the first arm still permits a right-arm hit.
        let q = format!("{PFX} ASK {{ ?s ex:tag ex:start .
            {{ ?d ex:p ?s, ?v . ?v ex:tag ?w FILTER(?v != ?w && ?w != ?w) }} UNION {{ {arm} }} }}");
        assert_eq!(assert_on_off_equal(&g, &q).len(), 1);

        // An outer binding must not turn an arm-local unbound error into true.
        let q = format!("{PFX} SELECT ?n WHERE {{ ?s ex:tag ex:start .
            {{ ?v ex:name ?n FILTER(?s != ?v) }} UNION {{ {arm} }} }}");
        assert_eq!(assert_declines(&g, &q).len(), 7);
        for filter in ["?s != ?v || ?v = ?s", "sameTerm(?v, ?s)"] {
            let q = format!("{PFX} SELECT * WHERE {{ ?d ex:p ?s, ?v FILTER({filter}) }}");
            assert!(!assert_declines(&g, &q).is_empty());
        }
    }

    #[test]
    fn filtered_probe_work_limit_discards_partial_results() {
        let g = Graph::load_str(
            &format!("{PFX} ex:x ex:p ex:a, ex:b, ex:c . ex:y ex:p ex:a, ex:b ."),
            "turtle",
        )
        .unwrap();
        let q = format!("{PFX} SELECT ?a ?b WHERE {{ ?s ex:p ?a, ?b FILTER(?a != ?b) }}");
        assert_eq!(assert_on_off_equal(&g, &q).len(), 8);
        // Comparable ranges decline before starting the probe.
        let ttl: String = (0..257).map(|i| format!("ex:z ex:p ex:v{i} .\n")).collect();
        // Singletons lower the average fan-out without changing the pairs
        // or the actual work for the selected subject.
        let wide = Graph::load_str(
            &format!("{PFX} {ttl} ex:z ex:q ex:a, ex:b . ex:x ex:p ex:a . ex:y ex:p ex:b ."),
            "turtle",
        )
        .unwrap();
        PROBE_SCANS.set(0);
        assert_eq!(assert_declines(&wide, &q).len(), 257 * 256);
        assert_eq!(PROBE_SCANS.get(), 0);
        // The two seed rows share a key. Group them before the wide lookup.
        let skew = format!("{PFX} SELECT ?a ?b WHERE {{ ?s ex:q ?a ; ex:p ?b FILTER(?a != ?b) }}");
        PROBE_ROWS.set(0);
        let rows = assert_declines(&wide, &skew);
        assert_eq!(PROBE_ROWS.get(), 0);
        assert_eq!(rows.len(), 2 * 257);
        assert_eq!(rows, general_bag(&wide, &skew));
        // A single seed can still reach almost the entire other input. Only
        // complete results may survive the switch to the ordinary plan.
        let single =
            format!("{PFX} SELECT ?b WHERE {{ ?s ex:q ex:a ; ex:p ?b FILTER(ex:a != ?b) }}");
        PROBE_ROWS.set(0);
        let rows = assert_declines(&wide, &single);
        assert!(PROBE_ROWS.get() > 1);
        assert_eq!(rows.len(), 257);
        assert_eq!(rows, general_bag(&wide, &single));
        let b = QueryBudget { max_rows: Some(100), ..Default::default() };
        let before = fired();
        assert_eq!(query_with_budget(&g, &q, &b).unwrap().len(), 8);
        assert_eq!(fired(), before);
    }

    #[test]
    fn ask_and_limit_use_the_value_join() {
        let matching = load(concat!(
            "<http://ex/a1> <http://ex/creator> <http://ex/p1> .\n",
            "<http://ex/i1> <http://ex/editor> <http://ex/p2> .\n",
            "<http://ex/p1> <http://ex/name> \"Ann\" .\n",
            "<http://ex/p2> <http://ex/name> \"Ann\" .\n",
        ));
        let disjoint = load(concat!(
            "<http://ex/a1> <http://ex/creator> <http://ex/p1> .\n",
            "<http://ex/i1> <http://ex/editor> <http://ex/p2> .\n",
            "<http://ex/p1> <http://ex/name> \"Ann\" .\n",
            "<http://ex/p2> <http://ex/name> \"Bob\" .\n",
        ));
        let body = "?a ex:creator ?p1 . ?i ex:editor ?p2 . ?p1 ex:name ?n1 . ?p2 ex:name ?n2 FILTER(?n1 = ?n2)";
        for g in [&matching, &disjoint] {
            assert_on_off_equal(g, &format!("{PFX} ASK {{ {body} }}"));
            assert_on_off_equal(g, &format!("{PFX} SELECT ?n1 WHERE {{ {body} }} LIMIT 1"));
        }
        assert_eq!(query(&matching, &format!("{PFX} ASK {{ {body} }}")).unwrap().rows.len(), 1);
        assert!(query(&disjoint, &format!("{PFX} ASK {{ {body} }}")).unwrap().rows.is_empty());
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
