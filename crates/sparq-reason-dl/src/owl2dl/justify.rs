//! Subset-minimal justifications by testing deletions of structural axioms.

use super::datatypes::DatatypeMap;
use super::model::Ontology;
use super::reasoner::{Budget, Consistency, DlReport, Reasoner};
use super::vocab::iri_of;
use sparq_core::dict::{Dict, Id};

/// Justifications proved minimal within the caller's limits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Justifications {
    /// Input triple indices of one subset-minimal inconsistency explanation.
    pub inconsistency: Option<Vec<usize>>,
    /// A class ID and the input triple indices of one subset-minimal explanation of its
    /// unsatisfiability. Classes for which minimality could not be proved are omitted.
    pub unsatisfiable: Vec<(Id, Vec<usize>)>,
}

/// Explains the inconsistency or each classified unsatisfiable class of `report` for `onto`.
/// Each probe uses `budget`, and at most `max_checks` probes are shared across the report.
/// Use the datatype map of the original check. The result refers to logical axioms, with
/// RDF syntax triples included. Declarations supply typing context during probing.
#[must_use]
pub fn justify(
    dict: &Dict,
    onto: &Ontology,
    report: &DlReport,
    budget: Budget,
    map: DatatypeMap,
    mut max_checks: usize,
) -> Justifications {
    let inconsistent = report.consistency == Consistency::Inconsistent;
    let unsatisfiable = report
        .classification
        .as_ref()
        .map_or(&[][..], |c| c.unsatisfiable.as_slice());
    if max_checks == 0 || (!inconsistent && unsatisfiable.is_empty()) {
        return Justifications::default();
    }
    let mut subset = onto.clone();
    // An inconsistency of local axioms also holds after imports. Imports are irrelevant
    // to the explanation and would obscure a satisfiable answer on a tested subset.
    subset.imports.clear();
    let probe = |remaining: &mut usize, subset: &Ontology, class: Option<&str>| {
        *remaining = remaining.checked_sub(1)?;
        let verdict = Reasoner::new_with_datatype_map(dict, subset, budget, map)
            .ok()
            .and_then(|r| match class {
                Some(iri) => r.is_satisfiable(iri).map(|sat| !sat),
                None => match r.consistency() {
                    Consistency::Inconsistent => Some(true),
                    Consistency::Consistent => Some(false),
                    Consistency::Unknown(_) => None,
                },
            });
        Some(verdict)
    };
    let mut out = Justifications::default();
    if inconsistent {
        out.inconsistency = minimize(&mut subset, |subset| probe(&mut max_checks, subset, None));
    } else {
        // Order by IRI so the shared limit is independent of dictionary IDs.
        let mut classes: Vec<_> = unsatisfiable
            .iter()
            .filter_map(|&id| iri_of(dict, id).map(|iri| (iri, id)))
            .collect();
        classes.sort_unstable();
        for (iri, id) in classes {
            if max_checks == 0 {
                break;
            }
            subset.axioms.clone_from(&onto.axioms);
            if let Some(source) = minimize(&mut subset, |subset| {
                probe(&mut max_checks, subset, Some(&iri))
            }) {
                out.unsatisfiable.push((id, source));
            }
        }
    }
    out
}

fn minimize(
    subset: &mut Ontology,
    mut probe: impl FnMut(&Ontology) -> Option<Option<bool>>,
) -> Option<Vec<usize>> {
    // Work backwards so deletions leave every earlier index intact. A countermodel for
    // a deletion remains a countermodel after further deletions by monotonicity.
    let mut unresolved = Vec::new();
    for i in (0..subset.axioms.len()).rev() {
        if !subset.axioms[i].axiom.is_logical() {
            continue;
        }
        let axiom = subset.axioms.remove(i);
        match probe(subset)? {
            Some(true) => continue,
            Some(false) => {}
            None => unresolved.push(axiom.clone()),
        }
        subset.axioms.insert(i, axiom);
    }
    // A probe can abstain on an axiom combination it can decide after other removals.
    // Retry these deletions on the smaller set. A proved countermodel needs no retest.
    while !unresolved.is_empty() {
        let mut removed = false;
        let mut retry = Vec::new();
        for pending in unresolved {
            let i = subset.axioms.iter().position(|a| a == &pending)?;
            let axiom = subset.axioms.remove(i);
            match probe(subset)? {
                Some(true) => {
                    removed = true;
                    continue;
                }
                Some(false) => {}
                None => retry.push(pending),
            }
            subset.axioms.insert(i, axiom);
        }
        if !removed && !retry.is_empty() {
            return None;
        }
        unresolved = retry;
    }
    if probe(subset)? != Some(true) {
        return None;
    }
    let mut source: Vec<_> = subset
        .logical_axioms()
        .flat_map(|a| a.source.iter().copied())
        .collect();
    source.sort_unstable();
    source.dedup();
    Some(source)
}
