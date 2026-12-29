//! Lower one checked Datalog stratum to the shared rules kernel. Aggregate
//! bodies read completed lower strata, so their tables are constant for
//! the whole fixpoint. DRed uses the same lowering for positive strata.

use super::{AggAtom, AggFunc, DTerm, Program, Rule, Stratification};
use crate::n3::bounded::Truncation;
pub(crate) use crate::n3::kernel::EvalStats;
use crate::n3::kernel::{CTerm, CompiledRule, FactStore, Kernel, Layout, PatternStep, Step};
use crate::ClosureLimits;
use rustc_hash::{FxHashMap, FxHashSet};
use sparq_core::dict::{Dict, Id};
use sparq_substrate::numeric::{as_numeric, ArithOp, Num};
use sparq_substrate::rows::{Row, NO_ID};
use std::cmp::Ordering;

const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

/// Evaluate `program` (already checked by [`super::stratify`]) over `facts` and
/// return the full closure (inputs + derivations, de-duplicated; treat as a set).
pub(super) fn eval_stratified(
    dict: &mut Dict,
    facts: &[[Id; 3]],
    program: &Program,
    strat: &Stratification,
) -> Vec<[Id; 3]> {
    let mut stats = EvalStats::default();
    eval_stratified_with_stats(dict, facts, program, strat, &mut stats, false)
}

/// The instrumented engine behind [`eval_stratified`]. `force_full` disables the
/// delta restriction so every rule re-runs against the full store each round —
/// exactly the Phase-1 naive discipline; the differential and stats tests use it as
/// the in-engine baseline (the independent `oracle` stays the external reference).
pub(super) fn eval_stratified_with_stats(
    dict: &mut Dict,
    facts: &[[Id; 3]],
    program: &Program,
    strat: &Stratification,
    stats: &mut EvalStats,
    force_full: bool,
) -> Vec<[Id; 3]> {
    let mut store = FactStore::default();
    for f in facts {
        store.insert(*f);
    }
    for s in 0..strat.n_strata {
        let rules: Vec<&Rule> = program
            .rules
            .iter()
            .zip(&strat.rule_stratum)
            .filter(|(_, rs)| **rs == s)
            .map(|(r, _)| r)
            .collect();
        run_stratum(dict, &rules, &mut store, stats, force_full);
    }
    store.list
}

pub(super) fn unbounded() -> Truncation {
    Truncation::top_level_with(ClosureLimits {
        max_rounds: usize::MAX,
        max_facts: usize::MAX,
        max_term_bytes: usize::MAX,
        max_join_rows: usize::MAX,
        max_total_join_rows: usize::MAX,
        deadline: None,
    })
}

pub(super) fn run_stratum(
    dict: &mut Dict,
    rules: &[&Rule],
    store: &mut FactStore,
    stats: &mut EvalStats,
    force_full: bool,
) {
    if rules.is_empty() {
        return;
    }
    let run = unbounded();
    let (syms, rules) = lower(dict, rules, store, &run, force_full);
    let mut kernel = Kernel::datalog(&syms, &run, stats);
    kernel
        .run_stratum(dict, store, rules.iter())
        .expect("Datalog has no closure limits");
}

/// The parser already interned every constant. Keep its id in the binding
/// table, preserving the variable slots assigned by the parser.
pub(super) fn lower(
    dict: &mut Dict,
    rules: &[&Rule],
    store: &FactStore,
    run: &Truncation,
    force_full: bool,
) -> (Vec<Id>, Vec<CompiledRule>) {
    fn term(syms: &mut Vec<Id>, t: DTerm) -> CTerm {
        match t {
            DTerm::Var(v) => CTerm::Var(v),
            DTerm::Const(id) => {
                let i = syms.len();
                syms.push(id);
                CTerm::Const(i as u32)
            }
        }
    }
    let mut syms = Vec::new();
    let mut compiled = Vec::with_capacity(rules.len());
    for r in rules {
        let mut bound = FxHashSet::default();
        let mut steps = Vec::new();
        for a in &r.positive {
            let terms = a.t.map(|t| term(&mut syms, t));
            steps.push(Step::Pattern(PatternStep::new(terms, &mut bound)));
        }
        let join_steps = (0..steps.len()).collect();
        for agg in &r.aggregates {
            let mut local = FxHashSet::default();
            let pats: Vec<_> = agg
                .body
                .iter()
                .map(|a| PatternStep::new(a.t.map(|t| term(&mut syms, t)), &mut local))
                .collect();
            let rows = Kernel::new(&syms, run).matches(
                vec![std::iter::repeat_n(NO_ID, agg.n_slots).collect()],
                &pats,
                store,
                agg.n_slots,
            );
            let columns = agg
                .on
                .iter()
                .map(|&(_, v)| CTerm::Var(v))
                .chain([CTerm::Var(agg.out)]);
            steps.push(Step::Table {
                layout: Layout::new(columns, &mut bound),
                rows: aggregate_table(dict, agg, rows),
            });
        }
        for group in &r.negated {
            let mut local = bound.clone();
            let pats = group
                .iter()
                .map(|a| PatternStep::new(a.t.map(|t| term(&mut syms, t)), &mut local))
                .collect();
            let wildcards = local.difference(&bound).map(|&v| v as usize).collect();
            steps.push(Step::NotIncludes { pats, wildcards });
        }
        for f in &r.filters {
            steps.push(Step::Filter {
                a: term(&mut syms, f.a),
                op: f.op,
                b: term(&mut syms, f.b),
            });
        }
        compiled.push(CompiledRule {
            steps,
            conclusion: r
                .head
                .iter()
                .map(|a| a.t.map(|t| term(&mut syms, t)))
                .collect(),
            join_steps,
            needs_full: force_full || (!r.negated.is_empty() && !r.positive.is_empty()),
            n_slots: r.n_slots,
        });
    }
    (syms, compiled)
}

/// Group distinct full matches by the ON variables and emit [on…, value].
fn aggregate_table(dict: &mut Dict, agg: &AggAtom, rows: Vec<Row>) -> Vec<Row> {
    // Distinct full tuples, then aggregate per ON-group. A non-numeric
    // input fails only that body row, matching FILTER's fail-closed posture.
    let distinct: FxHashSet<Row> = rows.into_iter().collect();
    let mut groups: FxHashMap<Vec<Id>, Vec<(Id, Num)>> = FxHashMap::default();
    let mut counts: FxHashMap<Vec<Id>, u64> = FxHashMap::default();
    let mut distinct_counts: FxHashMap<Vec<Id>, FxHashSet<Id>> = FxHashMap::default();
    for r in &distinct {
        let key: Vec<Id> = agg.on.iter().map(|&(l, _)| r[l as usize]).collect();
        if agg.func == AggFunc::Count {
            if agg.distinct {
                let value = r[agg.value.expect("COUNT DISTINCT has a value slot") as usize];
                distinct_counts.entry(key).or_default().insert(value);
            } else {
                *counts.entry(key).or_insert(0) += 1;
            }
        } else {
            let id = r[agg.value.expect("numeric aggregate has a value slot") as usize];
            let oxrdf::Term::Literal(lit) = dict.term(id) else {
                continue;
            };
            let Some(num) = as_numeric(&lit) else {
                continue;
            };
            groups.entry(key).or_default().push((id, num));
        }
    }
    for (key, values) in distinct_counts {
        counts.insert(key, values.len() as u64);
    }
    let mut out = Vec::with_capacity(groups.len() + counts.len());
    for (key, cnt) in counts {
        let value_id = dict.intern_lit(&cnt.to_string(), XSD_INTEGER, None);
        let mut row: Row = Row::from_slice(&key);
        row.push(value_id);
        out.push(row);
    }
    for (key, mut values) in groups {
        if let Some(value_id) = fold_numeric_group(dict, agg.func, &mut values) {
            let mut row: Row = Row::from_slice(&key);
            row.push(value_id);
            out.push(row);
        }
    }
    out
}

/// Fold one `ON`-group's `(term id, numeric value)` pairs into the aggregate's
/// result term — `None` for an empty group (and for an exact-type division by zero,
/// which `AVG` cannot reach since a non-empty group has a non-zero count).
///
/// # Numeric semantics of `SUM` / `MIN` / `MAX` / `AVG` (sq-r2nor)
///
/// The DECIDED rule, matching the `FILTER` posture documented on the module: the
/// operands are the **whole shared XSD numeric tower** — `xsd:float` and `xsd:double`
/// are first-class alongside the exact `integer`/`decimal` tiers, not rejected. Rows
/// whose value term is not a well-formed numeric literal fail closed (the caller drops
/// them before this point); a group left empty by that filtering produces no row.
///
/// * **`SUM` / `AVG` promote** per XPath operand promotion
///   ([`Num::binop`]): any `xsd:double` operand makes the result `xsd:double`, any
///   `xsd:float` (and no double) makes it `xsd:float`; otherwise the exact tier is kept
///   (`AVG` over integers is an `xsd:decimal`, as SPARQL requires).
/// * **`MIN` / `MAX` never promote or mint** — they return one of the INPUT terms
///   verbatim, so `MIN` over `{"1"^^xsd:long, "9"^^xsd:short}` yields the `xsd:long`.
///
/// ## Determinism (the explicit rule the float tiers need)
///
/// Floating-point addition is **not associative**, and the value order has ties across
/// tiers, so a fold in hash-iteration order could derive a different closure from the
/// same store depending on the order facts happened to be derived in (semi-naive vs
/// forced-full, or a different insertion order). Aggregates are already non-monotonic —
/// that is why they are stratified — but they must still be a FUNCTION of the completed
/// lower strata. So the fold order is pinned:
///
/// * `SUM`/`AVG` add in ascending [`Num::cmp_total`] order, ties broken by RDF-term
///   CONTENT (`cmp_term_content`), so the result depends only on the group's multiset
///   of value terms;
/// * `MIN`/`MAX` are order-independent by construction: `cmp_total` is a total order, and
///   a tie between two DISTINCT terms of equal value (`"1"^^xsd:integer` vs
///   `"1.0"^^xsd:double`, or `+0.0` vs `-0.0`) is resolved by that same content order for
///   both functions.
///
/// The tie-break is deliberately NOT the dictionary [`Id`]: an id is assigned by
/// interning order, which is not itself a function of the completed lower strata — see
/// `cmp_term_content`.
///
/// ## `NaN` and `-0.0`
///
/// [`Num::cmp_total`] totalises `NaN` BELOW `-INF`, so `MIN` of a group containing a
/// `NaN` is that `NaN`, and `MAX` ignores `NaN`s unless every value is one. `NaN` is
/// deliberately NOT a row-level failure here, unlike `FILTER` — which uses the
/// *relational* comparison, where `NaN` is an XPath type error. `SUM`/`AVG` propagate
/// `NaN` per IEEE-754. `+0.0` and `-0.0` compare EQUAL under `cmp_total`, so the sign of
/// the term `MIN`/`MAX` returns for such a group is decided by the content tie-break
/// (`-0.0` sorts before `0.0` lexically): it is not determined by the values alone, but it
/// IS determined by the group's terms. `SUM`/`AVG` follow IEEE-754 (`+0.0 + -0.0` is
/// `+0.0`).
// `pub(super)` so the acceptance suite can pin the fold-order rule directly, with the
// group handed to it in adversarial permutations (the join/hash order is not steerable
// from the program text).
pub(super) fn fold_numeric_group(
    dict: &mut Dict,
    func: AggFunc,
    values: &mut [(Id, Num)],
) -> Option<Id> {
    match func {
        AggFunc::Count => unreachable!("COUNT is folded from the count maps, not the value list"),
        AggFunc::Min | AggFunc::Max => values
            .iter()
            .copied()
            .reduce(|a, b| {
                let keep_a = match a.1.cmp_total(b.1) {
                    Ordering::Equal => cmp_term_content(dict, a.0, b.0) != Ordering::Greater,
                    Ordering::Less => func == AggFunc::Min,
                    Ordering::Greater => func == AggFunc::Max,
                };
                if keep_a {
                    a
                } else {
                    b
                }
            })
            .map(|(id, _)| id),
        AggFunc::Sum | AggFunc::Avg => {
            let count = values.len() as i64;
            values.sort_by(|a, b| {
                a.1.cmp_total(b.1)
                    .then_with(|| cmp_term_content(dict, a.0, b.0))
            });
            values
                .iter()
                .map(|(_, n)| *n)
                .reduce(|a, b| a.binop(b, ArithOp::Add).expect("addition is total"))
                .and_then(|sum| {
                    let result = if func == AggFunc::Avg {
                        sum.binop(Num::Int(count), ArithOp::Div)?
                    } else {
                        sum
                    };
                    Some(dict.intern_lit(
                        &result.canonical_lexical(),
                        result.datatype().as_str(),
                        None,
                    ))
                })
        }
    }
}

/// A total order on two term ids by RDF-term CONTENT — the tie-break
/// [`fold_numeric_group`] applies to two terms of equal numeric value.
///
/// It is deliberately NOT the dictionary [`Id`] order. An `Id` is assigned by INTERNING
/// order, which is not a function of the completed lower strata: an earlier stratum's
/// aggregate mints its computed literals while iterating a hash map, so two evaluations
/// of the same program over the same facts (semi-naive vs forced-full, or a different
/// insertion order) can intern two equal-valued terms with opposite ids — as can two
/// separately loaded copies of logically equal input. An id tie-break would then let
/// `MIN`/`MAX` emit a DIFFERENT input term, and `SUM`/`AVG` add equal-valued operands in
/// a different (promotion-sensitive, so not value-preserving) order, for the same logical
/// facts. Ordering the literal's `(datatype, lexical form, language)` instead depends on
/// nothing but the terms themselves.
///
/// Every id reaching here is a numeric literal — the caller drops rows whose value term
/// is not one — so the non-literal arm is unreachable; it falls back to the id purely to
/// keep the order total.
fn cmp_term_content(dict: &Dict, a: Id, b: Id) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    match (dict.term(a), dict.term(b)) {
        (oxrdf::Term::Literal(x), oxrdf::Term::Literal(y)) => x
            .datatype()
            .as_str()
            .cmp(y.datatype().as_str())
            .then_with(|| x.value().cmp(y.value()))
            .then_with(|| x.language().cmp(&y.language())),
        _ => a.cmp(&b),
    }
}
