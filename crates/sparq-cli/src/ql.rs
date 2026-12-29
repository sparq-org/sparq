//! Query-only OWL 2 QL. Extraction, consistency, pruning and execution see
//! the same loaded default graph, including the loader's choice of indexes.

use oxrdf::{vocab::rdf, NamedNode, TermRef, Triple};
use sparq_core::{dict::Id, store::Pattern, Graph};
use sparq_engine::PreparedQuery;
use sparq_reason_ql::{
    check_consistency_with, rewrite_with_data, Basic, DataFacts, QlConsistency, QlConsistencyGap,
    Role, TBox,
};
use std::cell::Cell;
use std::ops::ControlFlow;
use std::time::Instant;

pub(super) fn prepare(graph: &Graph, sparql: &str) -> PreparedQuery {
    // Gate the original algebra before any engine optimisation can change its shape.
    let (query, versions) =
        sparq_engine::parse_versioned_query(spargebra::SparqlParser::new(), sparql)
            .unwrap_or_else(|e| super::die_query(e.to_string()));
    let start = Instant::now();
    let dict = graph.dict();
    let triples: Vec<_> = graph
        .iter_ids()
        .map(|[s, p, o]| Triple {
            subject: dict.term(s).try_into().expect("RDF subject"),
            predicate: dict.term(p).try_into().expect("RDF predicate"),
            object: dict.term(o),
        })
        .collect();
    let tbox = TBox::extract(&triples);
    let consistent = match check_consistency_with(&tbox, &triples) {
        QlConsistency::Consistent => true,
        QlConsistency::Inconsistent(violation) => {
            eprintln!(
                "OWL 2 QL graph is inconsistent. Violated axiom {}. Every answer would follow.",
                violation.axiom
            );
            std::process::exit(1);
        }
        QlConsistency::Unknown(gap) => {
            let why = match gap {
                QlConsistencyGap::NotFullyCaptured { .. } => "incomplete ontology capture",
                QlConsistencyGap::UncapturedNegativeAxioms { .. } => "uncaptured negative axioms",
                QlConsistencyGap::UncheckedLiterals => "unchecked literals",
                QlConsistencyGap::RewritingTooLarge => {
                    "violation query exceeded the QL rewriting limit"
                }
            };
            eprintln!(
                "NOTE: OWL 2 QL consistency unknown ({why}). Answers may be incomplete. \
                 skipped_axioms={}, unrecognised_schema={}, consistency_uncaptured={}",
                tbox.skipped, tbox.unrecognised_schema, tbox.consistency_uncaptured
            );
            false
        }
    };
    drop(triples);
    let facts = StoreFacts {
        graph,
        consistent,
        remaining: Cell::new(100_000),
    };
    let rewritten = rewrite_with_data(&query, &tbox, &facts).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    let r = rewritten.report;
    eprintln!(
        "rewrote [OWL 2 QL] {} -> {} disjuncts (pruned by absence {}, inclusion {}, disjointness {}) in {:.3}ms",
        r.disjuncts_before_minimisation, r.disjuncts, r.pruned_empty, r.pruned_inclusion,
        r.pruned_disjoint, start.elapsed().as_secs_f64() * 1e3
    );
    PreparedQuery::from_query_with_versions(rewritten.query, versions)
        .unwrap_or_else(|e| super::die_query(e))
}

struct StoreFacts<'a> {
    graph: &'a Graph,
    consistent: bool,
    remaining: Cell<usize>,
}

impl StoreFacts<'_> {
    /// A basic concept is a scan pattern and the column containing its members.
    fn concept(&self, b: &Basic) -> (Pattern, usize) {
        let iri = |s| Some(self.graph.dict().lookup_iri(s));
        match b {
            Basic::Class(c) => ([None, iri(rdf::TYPE.as_str()), iri(c)], 0),
            Basic::Exists(r) => ([None, iri(&r.iri), None], if r.inverse { 2 } else { 0 }),
        }
    }

    /// A dependency requires checking the entire left extension. Decline
    /// expensive scans instead of extrapolating from a sample.
    fn all(&self, pattern: Pattern, test: impl Fn([Id; 3]) -> bool) -> bool {
        let store = self.graph.store();
        let Some(left) = self.remaining.get().checked_sub(store.estimate(&pattern)) else {
            return false;
        };
        self.remaining.set(left);
        let scan = store.scan(&pattern);
        scan.rows.iter().all(|row| test(scan.to_spo(row)))
    }

    fn exists(&self, pattern: Pattern) -> bool {
        self.graph
            .store()
            .scan_batches(&pattern, None, |_| ControlFlow::Break(()))
            .is_break()
    }
}

impl DataFacts for StoreFacts<'_> {
    fn may_match(&self, s: Option<TermRef<'_>>, p: &str, o: Option<TermRef<'_>>) -> bool {
        self.graph
            .pattern(
                s.map(TermRef::into_owned).as_ref(),
                Some(&NamedNode::new_unchecked(p)),
                o.map(TermRef::into_owned).as_ref(),
            )
            .is_some_and(|pattern| self.exists(pattern))
    }

    fn concept_included(&self, sub: &Basic, sup: &Basic) -> bool {
        let (source, from) = self.concept(sub);
        let (target, to) = self.concept(sup);
        self.all(source, |row| {
            let mut pattern = target;
            pattern[to] = Some(row[from]);
            self.exists(pattern)
        })
    }

    fn role_included(&self, sub: &Role, sup: &Role) -> bool {
        let p = self.graph.dict().lookup_iri(&sub.iri);
        let q = self.graph.dict().lookup_iri(&sup.iri);
        self.all([None, Some(p), None], |[s, _, o]| {
            let triple = if sub.inverse == sup.inverse {
                [s, q, o]
            } else {
                [o, q, s]
            };
            self.graph.store().contains(triple)
        })
    }

    fn is_consistent(&self) -> bool {
        self.consistent
    }
}
