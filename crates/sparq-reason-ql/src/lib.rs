#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)] // sq-t5bne: crate has zero `unsafe`.

//! The `cq` gate and `dllite` ontology extractor are always available. With
//! `experimental`, PerfectRef carries answer tuples through saturation. The
//! same worklist folds tree witnesses. Production adds bounded containment. A caller
//! can supply `DataFacts` to prune that union for one asserted snapshot.
//! The emitter restores all answer columns before applying branch modifiers.
//! The optional `ql-consistency` checker reuses PerfectRef on boolean violation
//! queries against one shared index. Each query has its own [`MAX_REWRITING_CQS`]
//! limit. A violation can still prove inconsistency when another check exceeds it.

#[cfg(feature = "ql-consistency")]
mod consistency;
mod cq;
mod dllite;
#[cfg(feature = "experimental")]
mod emit;
#[cfg(feature = "experimental")]
mod minimise;
#[cfg(feature = "experimental")]
mod perfectref;
#[cfg(feature = "experimental")]
mod prune;
#[cfg(feature = "experimental")]
mod treewitness;

#[cfg(feature = "ql-consistency")]
pub use consistency::{
    check_consistency, check_consistency_with, QlConsistency, QlConsistencyGap, QlViolation,
};
pub use cq::{
    as_conjunctive_query, as_ucq, ConjunctiveQuery, CqError, Ucq, ValuesBlock, MAX_REWRITING_CQS,
};
pub use dllite::{Basic, ConceptInclusion, NegativeInclusion, Role, TBox};
#[cfg(feature = "experimental")]
pub use prune::DataFacts;

#[cfg(feature = "experimental")]
use spargebra::algebra::GraphPattern;
#[cfg(feature = "experimental")]
use spargebra::Query;

/// A successful rewriting and its [`RewriteReport`].
#[cfg(feature = "experimental")]
#[derive(Clone, Debug)]
pub struct Rewritten {
    /// Ready to evaluate over the asserted graph. SELECT returns distinct projected
    /// tuples, even when several proofs yield the same answer.
    pub query: Query,
    /// What the TBox extraction and rewrite produced (disjunct count, skipped non-QL axioms).
    pub report: RewriteReport,
}

/// A tally of the rewrite, so a caller can honestly surface what happened.
#[cfg(feature = "experimental")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RewriteReport {
    /// Number of emitted disjuncts. This can be zero after pruning or when every
    /// branch would require a literal subject.
    pub disjuncts: usize,
    /// TBox axioms outside the rewriting fragment. See [`TBox::skipped`].
    pub skipped_axioms: usize,
    /// Number of disjuncts before containment and data-aware pruning.
    pub disjuncts_before_minimisation: usize,
    /// Dropped because an asserted triple pattern cannot match.
    pub pruned_empty: usize,
    /// Dropped by containment using verified data inclusions.
    pub pruned_inclusion: usize,
    /// Dropped because a match would contradict a confirmed consistency verdict.
    pub pruned_disjoint: usize,
}

/// Rewrite a conjunctive SELECT or ASK, including a union of such queries, under
/// the positive DL-Lite_R inclusions extracted from `tbox`. Run the resulting query
/// over the unmodified default graph. Check consistency separately, since an
/// inconsistent graph entails every tuple.
///
/// The [gate](as_ucq) rejects unsupported queries with [`CqError::OutOfScope`].
/// Rewriting also rejects `rdf:type` patterns without a named class as object.
/// All rewriting entry points return [`CqError::TooLarge`] if saturation would
/// exceed [`MAX_REWRITING_CQS`] across the query, before minimisation or pruning.
/// Each branch can have its own fully bound VALUES and stable FILTERs over projected
/// variables. Reduction may bind two columns to the same term or to a constant.
/// The emitter restores the original bindings before applying those modifiers and
/// deduplicates SELECT rows after projection.
///
/// The PerfectRef worklist folds unshared existential witnesses. It never consumes
/// an answer or a shared join. For bounded containment use [`rewrite_production`].
/// For a specific asserted snapshot see [`rewrite_with_data`].
///
/// ```
/// # #[cfg(feature = "experimental")] {
/// use oxrdf::Triple;
/// use spargebra::SparqlParser;
/// use sparq_reason_ql::rewrite;
/// use std::str::FromStr;
///
/// // TBox: Manager rdfs:subClassOf Employee.
/// let tbox = vec![Triple::from_str(
///     "<http://ex/Manager> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://ex/Employee> ."
/// ).unwrap()];
/// let q = SparqlParser::new().parse_query(
///     "SELECT ?x WHERE { ?x <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Employee> }"
/// ).unwrap();
/// let r = rewrite(&q, &tbox).unwrap();
/// // The UCQ now also matches Managers, who are certainly Employees.
/// assert_eq!(r.report.disjuncts, 2);
/// # }
/// ```
#[cfg(feature = "experimental")]
pub fn rewrite(query: &Query, tbox: &[oxrdf::Triple]) -> Result<Rewritten, CqError> {
    rewrite_ucq(
        query,
        as_ucq(query)?,
        &TBox::extract(tbox),
        Mode::Baseline,
        MAX_REWRITING_CQS,
    )
}

/// As [`rewrite`], with bounded containment minimisation after saturation.
/// A disjunct can be removed only when a homomorphism proves that another live
/// disjunct supplies all of its answer tuples. An undecided comparison keeps it.
///
/// ```
/// # #[cfg(feature = "experimental")] {
/// use oxrdf::Triple;
/// use spargebra::SparqlParser;
/// use sparq_reason_ql::rewrite_production;
/// use std::str::FromStr;
///
/// // TBox: Manager rdfs:subClassOf Employee.
/// let tbox = vec![Triple::from_str(
///     "<http://ex/Manager> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://ex/Employee> ."
/// ).unwrap()];
/// let q = SparqlParser::new().parse_query(
///     "SELECT ?x WHERE { ?x <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://ex/Employee> }"
/// ).unwrap();
/// let r = rewrite_production(&q, &tbox).unwrap();
/// // Employee + Manager: two incomparable disjuncts; nothing is redundant, so none is dropped.
/// assert_eq!(r.report.disjuncts, 2);
/// assert_eq!(r.report.disjuncts_before_minimisation, 2);
/// # }
/// ```
#[cfg(feature = "experimental")]
pub fn rewrite_production(query: &Query, tbox: &[oxrdf::Triple]) -> Result<Rewritten, CqError> {
    rewrite_ucq(
        query,
        as_ucq(query)?,
        &TBox::extract(tbox),
        Mode::Production,
        MAX_REWRITING_CQS,
    )
}

/// As [`rewrite_production`], specialised to the asserted snapshot described by
/// `data`. Reuse the [`TBox`] extracted for the consistency check. Only the
/// caller can vouch for the [`DataFacts`]. Recompute the rewriting if they change.
///
/// A graph found inconsistent entails everything and should be reported as
/// such instead of running a positive rewriting. If consistency is unknown,
/// leave [`DataFacts::is_consistent`] at its default.
#[cfg(feature = "experimental")]
pub fn rewrite_with_data(
    query: &Query,
    tbox: &TBox,
    data: &dyn DataFacts,
) -> Result<Rewritten, CqError> {
    rewrite_ucq(
        query,
        as_ucq(query)?,
        tbox,
        Mode::Data(prune::Pruner::new(data)),
        MAX_REWRITING_CQS,
    )
}

#[cfg(feature = "experimental")]
enum Mode<'a> {
    Baseline,
    Production,
    Data(prune::Pruner<'a>),
}

#[cfg(feature = "experimental")]
fn rewrite_ucq(
    query: &Query,
    ucq: Ucq,
    tbox: &TBox,
    mut mode: Mode<'_>,
    limit: usize,
) -> Result<Rewritten, CqError> {
    let mut report = RewriteReport {
        skipped_axioms: tbox.skipped,
        ..RewriteReport::default()
    };
    // Only identical modifiers let two branches share saturation and containment.
    let mut seeds: Vec<(&ConjunctiveQuery, Vec<perfectref::Cq>)> = Vec::new();
    for branch in &ucq.branches {
        let Some(start) = emit::cq_to_atoms(branch)? else {
            continue;
        };
        if let Some((_, starts)) = seeds.iter_mut().find(|(b, _)| {
            b.filter_exprs == branch.filter_exprs && b.values_blocks == branch.values_blocks
        }) {
            starts.push(start);
        } else {
            seeds.push((branch, vec![start]));
        }
    }
    let mut groups = Vec::new();
    for (branch, starts) in seeds {
        let mut disjuncts =
            perfectref::perfect_ref(starts, tbox, limit - report.disjuncts_before_minimisation)?;
        disjuncts.sort_unstable();
        report.disjuncts_before_minimisation += disjuncts.len();
        if !matches!(mode, Mode::Baseline) {
            disjuncts = minimise::minimise_ucq(disjuncts);
        }
        if let Mode::Data(pruner) = &mut mode {
            pruner.prune(&mut disjuncts, tbox, &mut report);
        }
        report.disjuncts += disjuncts.len();
        groups.push((disjuncts, branch));
    }
    let body = emit::ucq_to_pattern_per_branch(groups);
    Ok(Rewritten {
        query: rewrap(query, &ucq, body),
        report,
    })
}

/// Certain answers form a set. Project away witnesses before deduplicating
/// so overlapping disjuncts and multiple proofs never multiply an answer.
#[cfg(feature = "experimental")]
fn rewrap(original: &Query, ucq: &Ucq, body: GraphPattern) -> Query {
    match original {
        Query::Ask { base_iri, .. } => Query::Ask {
            dataset: None,
            pattern: body,
            base_iri: base_iri.clone(),
        },
        Query::Select { base_iri, .. } => Query::Select {
            dataset: None,
            pattern: GraphPattern::Distinct {
                inner: Box::new(GraphPattern::Project {
                    // An empty projection serialises as SELECT *. Keep witnesses
                    // local to EXISTS so reparsing cannot expose them as columns.
                    inner: Box::new(if ucq.distinguished.is_empty() {
                        GraphPattern::Filter {
                            expr: spargebra::algebra::Expression::Exists(Box::new(body)),
                            inner: Box::new(GraphPattern::default()),
                        }
                    } else {
                        body
                    }),
                    variables: ucq.distinguished.clone(),
                }),
            },
            base_iri: base_iri.clone(),
        },
        _ => unreachable!("only SELECT and ASK pass the UCQ gate"),
    }
}

#[cfg(all(test, feature = "experimental"))]
mod tests {
    use super::*;
    use oxrdf::Triple;
    use spargebra::SparqlParser;
    use std::str::FromStr;

    fn tbox(nt: &[&str]) -> Vec<Triple> {
        nt.iter().map(|l| Triple::from_str(l).unwrap()).collect()
    }

    fn q(s: &str) -> Query {
        SparqlParser::new().parse_query(s).unwrap()
    }

    const RDFS_SUB: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
    const TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

    #[test]
    fn saturation_counts_distinct_cqs_across_the_whole_query_before_pruning() {
        let schema = TBox::extract(&tbox(&[&format!("<urn:A> <{RDFS_SUB}> <urn:B> .")]));
        let run = |body: &str, limit| {
            let query = q(&format!("SELECT ?x {{ {body} }}"));
            rewrite_ucq(
                &query,
                as_ucq(&query).unwrap(),
                &schema,
                Mode::Production,
                limit,
            )
        };
        let overlap = "{ ?x a <urn:B> } UNION { ?x a <urn:A> }";
        assert_eq!(run(overlap, 2).unwrap().report.disjuncts, 2);
        assert_eq!(run("?x a <urn:B>", 1).unwrap_err(), CqError::TooLarge);
        let separate = "{ ?x a <urn:B> } UNION { ?x a <urn:A> FILTER(isIRI(?x)) }";
        assert_eq!(run(separate, 2).unwrap_err(), CqError::TooLarge);
        assert_eq!(run(separate, 3).unwrap().report.disjuncts, 3);
    }

    #[test]
    fn subclass_doubles_the_ucq() {
        let t = tbox(&[&format!("<http://ex/A> <{RDFS_SUB}> <http://ex/B> .")]);
        let query = q(&format!("SELECT ?x WHERE {{ ?x <{TYPE}> <http://ex/B> }}"));
        let r = rewrite(&query, &t).unwrap();
        assert_eq!(r.report.disjuncts, 2);
        // The rewritten query must serialise as a UNION (sanity that the fold happened).
        assert!(r.query.to_string().to_uppercase().contains("UNION"));
    }

    #[test]
    fn non_cq_is_rejected_not_rewritten() {
        let query = q(&format!(
            "SELECT ?x WHERE {{ ?x <{TYPE}> <http://ex/B> OPTIONAL {{ ?x <http://ex/r> ?y }} }}"
        ));
        let err = rewrite(&query, &[]).unwrap_err();
        assert!(matches!(err, CqError::OutOfScope(_)));
    }

    #[test]
    fn empty_tbox_is_identity_ucq() {
        let query = q(&format!("SELECT ?x WHERE {{ ?x <{TYPE}> <http://ex/B> }}"));
        let r = rewrite(&query, &[]).unwrap();
        assert_eq!(r.report.disjuncts, 1, "no TBox => UCQ is just the input CQ");
    }

    // sq-pbz04.3.1 — UCQ rewrite (B1): a top-level UNION rewrites each branch.
    #[test]
    fn ucq_input_rewrites_both_branches() {
        let t = tbox(&[&format!(
            "<http://ex/Manager> <{RDFS_SUB}> <http://ex/Employee> ."
        )]);
        let query = q(&format!(
            "SELECT ?x WHERE {{ {{ ?x <{TYPE}> <http://ex/Employee> }} UNION {{ ?x <{TYPE}> <http://ex/Contractor> }} }}"
        ));
        let r = rewrite(&query, &t).unwrap();
        // Employee branch rewrites to {Employee, Manager}; Contractor branch stays {Contractor}.
        // Total: 3 disjuncts.
        assert_eq!(
            r.report.disjuncts, 3,
            "UCQ input: Employee->2 + Contractor->1 = 3; report = {:?}",
            r.report
        );
    }

    // sq-pbz04.3.1 — intensional-atom guard (B6): rdfs:subClassOf as atom predicate
    // must be rejected even though it is a valid IRI constant.
    #[test]
    fn intensional_atom_rejected() {
        let query = q("PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#> \
             PREFIX : <http://ex/> \
             SELECT ?c WHERE { ?c rdfs:subClassOf :A }");
        let err = rewrite(&query, &[]).unwrap_err();
        assert!(
            matches!(err, CqError::OutOfScope(ref r) if r.contains("intensional")),
            "rdfs:subClassOf as atom predicate must be rejected as intensional; got {:?}",
            err
        );
    }

    // ---- BRANCH-AWARE emitter (sq-sg542): multi-branch UCQ with per-branch FILTER/VALUES ----
    // These shapes were previously REJECTED fail-closed (the single-passthrough emitter would have
    // hoisted branch[0]'s modifier over the WHOLE union — constraining branches that do not own it
    // and dropping later branches' modifiers). The branch-aware emitter now ANSWERS them: each
    // branch emits ITS OWN filter/values over ITS OWN sub-union. Full result-equivalence + the
    // leak-in-both-directions probes live in tests/branch_aware_emit.rs (with a faithful UCQ
    // evaluator); these unit tests pin ACCEPTANCE + emitted structure via both entry points.
    // sq-sg542

    /// `SELECT ?x { { ?x a :A FILTER(?x != :Bad) } UNION { ?x a :B } }` — branch[0] carries a
    /// FILTER. The branch-aware emitter wraps it around branch[0]'s sub-union ONLY, so branch[1]
    /// is unconstrained. Accepted + answered (formerly OutOfScope). sq-sg542
    #[test]
    fn union_with_branch_filter_now_answered() {
        let query = q(&format!(
            "PREFIX : <http://ex/> \
             SELECT ?x WHERE {{ \
               {{ ?x <{TYPE}> :A FILTER(?x != :Bad) }} \
               UNION \
               {{ ?x <{TYPE}> :B }} \
             }}"
        ));
        let r = rewrite(&query, &[]).unwrap();
        assert_eq!(
            r.report.disjuncts, 2,
            "two branches, identity rewrite each (no TBox); report = {:?}",
            r.report
        );
        assert!(
            r.query.to_string().to_uppercase().contains("FILTER"),
            "branch[0]'s FILTER must be re-applied in the rewritten query; got: {}",
            r.query
        );
        // The production path accepts + answers it too.
        let r2 = rewrite_production(&query, &[]).unwrap();
        assert_eq!(
            r2.report.disjuncts, 2,
            "rewrite_production: same two branches; report = {:?}",
            r2.report
        );
    }

    /// Branch[1]-filter variant: `SELECT ?x { { ?x a :A } UNION { ?x a :B FILTER(?x != :Bad) } }`.
    /// Branch[1]'s FILTER used to be silently dropped by the single-passthrough emitter; it is now
    /// applied to branch[1]'s sub-union only. Accepted + answered. sq-sg542
    #[test]
    fn union_with_branch1_filter_now_answered() {
        let query = q(&format!(
            "PREFIX : <http://ex/> \
             SELECT ?x WHERE {{ \
               {{ ?x <{TYPE}> :A }} \
               UNION \
               {{ ?x <{TYPE}> :B FILTER(?x != :Bad) }} \
             }}"
        ));
        let r = rewrite(&query, &[]).unwrap();
        assert_eq!(
            r.report.disjuncts, 2,
            "two branches; report = {:?}",
            r.report
        );
        assert!(
            r.query.to_string().to_uppercase().contains("FILTER"),
            "branch[1]'s FILTER must be re-applied; got: {}",
            r.query
        );
    }

    /// `SELECT ?x { { ?x a :A } UNION { ?x a :B VALUES ?x { :C } } }` — branch[1] carries a
    /// VALUES block. It used to be silently dropped by the single-passthrough emitter; the
    /// branch-aware emitter joins it onto branch[1]'s sub-union only. Accepted. sq-sg542
    #[test]
    fn union_with_branch_values_now_answered() {
        let query = q(&format!(
            "PREFIX : <http://ex/> \
             SELECT ?x WHERE {{ \
               {{ ?x <{TYPE}> :A }} \
               UNION \
               {{ ?x <{TYPE}> :B VALUES ?x {{ :C }} }} \
             }}"
        ));
        let r = rewrite(&query, &[]).unwrap();
        assert_eq!(
            r.report.disjuncts, 2,
            "two branches; report = {:?}",
            r.report
        );
        assert!(
            r.query.to_string().to_uppercase().contains("VALUES"),
            "branch[1]'s VALUES must be re-applied; got: {}",
            r.query
        );
        let r2 = rewrite_production(&query, &[]).unwrap();
        assert_eq!(
            r2.report.disjuncts, 2,
            "rewrite_production: same; report = {:?}",
            r2.report
        );
    }

    /// The SOUND case: a single-branch CQ with a FILTER on the distinguished variable
    /// must still be accepted, and the rewritten query must return the original answers.
    /// (branch[0] IS the whole query, so hoisting its filter is correct.)
    #[test]
    fn single_branch_filter_still_accepted_and_sound() {
        // No TBox — identity UCQ (1 disjunct). The FILTER is passed through.
        let query = q(&format!(
            "PREFIX : <http://ex/> \
             SELECT ?x WHERE {{ ?x <{TYPE}> :A FILTER(?x != :Bad) }}"
        ));
        let r = rewrite(&query, &[]).unwrap();
        // 1 disjunct (identity with no TBox), and the rewritten query must contain FILTER.
        assert_eq!(
            r.report.disjuncts, 1,
            "single-branch FILTER: identity UCQ (no TBox) = 1 disjunct; report = {:?}",
            r.report
        );
        assert!(
            r.query.to_string().to_uppercase().contains("FILTER"),
            "FILTER must be re-applied in the rewritten query; got: {}",
            r.query
        );
        // rewrite_production must also accept the single-branch case.
        let r2 = rewrite_production(&query, &[]).unwrap();
        assert_eq!(
            r2.report.disjuncts, 1,
            "rewrite_production: same single-branch result"
        );
    }
}
