//! Subset-minimal justifications by testing deletions of structural axioms.

use super::datatypes::DatatypeMap;
use super::dl_profile::collect_axiom;
use super::extract::extract_with_datatype_map;
use super::model::{EntityKind, MapIds, Ontology};
use super::reasoner::{Budget, Consistency, DlReport, Reasoner};
use super::vocab::{iri_of, Vocab, OWL, RDF, RDFS};
use rustc_hash::FxHashSet;
use sparq_core::dict::{Dict, Id};
use sparq_core::Graph;
use std::collections::BTreeSet;

/// A subset-minimal set of logical axioms and its RDF typing context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Justification {
    /// N-Triples lines encoding the selected logical axioms.
    pub triples: Vec<String>,
    /// N-Triples declarations that preserve entity kinds, including inferred kinds.
    /// Join these lines with [`Self::triples`] to replay the explanation.
    pub declarations: Vec<String>,
}

/// Justifications proved minimal within the caller's limits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Justifications {
    /// One subset-minimal inconsistency explanation.
    pub inconsistency: Option<Justification>,
    /// One subset-minimal explanation per explained class ID.
    pub unsatisfiable: Vec<(Id, Justification)>,
}

/// Explains the inconsistency or each classified unsatisfiable class of `report` for `onto`.
/// Each probe uses `budget`, and at most `max_checks` probes are shared across the report.
/// Pass the original RDF triples and datatype map. Each returned explanation is checked
/// after parsing its N-Triples and reverse mapping them with the same datatype map.
#[must_use]
pub fn justify(
    dict: &Dict,
    triples: &[[Id; 3]],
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
    let explanation = |remaining: &mut usize, subset: &mut Ontology, class: Option<&str>| {
        explain(dict, triples, subset, map, |dict, subset| {
            *remaining = remaining.checked_sub(1)?;
            let verdict = Reasoner::new_with_datatype_map(dict, subset, budget, map)
                .ok()
                .and_then(|r| match (class, r.consistency()) {
                    (Some(iri), Consistency::Consistent) => r.is_satisfiable(iri).map(|sat| !sat),
                    (None, Consistency::Inconsistent) => Some(true),
                    (None, Consistency::Consistent) => Some(false),
                    _ => None,
                });
            Some(verdict)
        })
    };
    let mut out = Justifications::default();
    if inconsistent {
        out.inconsistency = explanation(&mut max_checks, &mut subset, None);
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
            if let Some(proof) = explanation(&mut max_checks, &mut subset, Some(&iri)) {
                out.unsatisfiable.push((id, proof));
            }
        }
    }
    out
}

fn explain(
    dict: &Dict,
    triples: &[[Id; 3]],
    subset: &mut Ontology,
    map: DatatypeMap,
    mut probe: impl FnMut(&Dict, &Ontology) -> Option<Option<bool>>,
) -> Option<Justification> {
    minimize(subset, |subset| probe(dict, subset))?;
    let source: BTreeSet<_> = subset.logical_axioms().flat_map(|a| &a.source).collect();
    let proof = Justification {
        triples: source
            .into_iter()
            .map(|&i| {
                let &[s, p, o] = triples.get(i)?;
                Some(format!(
                    "{} {} {} .",
                    dict.term(s),
                    dict.term(p),
                    dict.term(o)
                ))
            })
            .collect::<Option<_>>()?,
        declarations: declarations(dict, subset, map),
    };
    let document = proof.declarations.join("\n") + "\n" + &proof.triples.join("\n");
    let (replay_dict, replay_triples) = Graph::parse_to_triples(&document, "ntriples").ok()?;
    let replay = extract_with_datatype_map(&replay_dict, &replay_triples, map).ok()?;
    // A verdict on the replay only verifies the proof if the same axioms were read.
    let expected: FxHashSet<_> = subset
        .logical_axioms()
        .map(|r| {
            r.axiom
                .map_ids(&mut |id| replay_dict.lookup(&dict.term(id)))
        })
        .collect();
    let actual: FxHashSet<_> = replay.logical_axioms().map(|r| r.axiom.clone()).collect();
    (expected == actual && probe(&replay_dict, &replay)? == Some(true)).then_some(proof)
}

fn declarations(dict: &Dict, subset: &Ontology, map: DatatypeMap) -> Vec<String> {
    use EntityKind as K;
    let v = Vocab::intern(dict);
    let mut kinds = BTreeSet::new();
    for rec in subset.logical_axioms() {
        collect_axiom(&rec.axiom, &mut |id, kind| {
            kinds.insert((id, kind));
        });
    }
    // Reverse mapping needs property kinds, custom datatype kinds, and explicit
    // class declarations for IRIs also used as properties. Built-ins already have types.
    kinds
        .iter()
        .filter_map(|&(id, kind)| {
            let iri = match kind {
                K::Class
                    if kinds.contains(&(id, K::ObjectProperty))
                        || kinds.contains(&(id, K::DataProperty)) =>
                {
                    format!("{OWL}Class")
                }
                K::ObjectProperty
                    if id != v.top_object_property && id != v.bottom_object_property =>
                {
                    format!("{OWL}ObjectProperty")
                }
                K::DataProperty if id != v.top_data_property && id != v.bottom_data_property => {
                    format!("{OWL}DatatypeProperty")
                }
                K::Datatype if map.builtin(&iri_of(dict, id)?).is_none() => {
                    format!("{RDFS}Datatype")
                }
                _ => return None,
            };
            Some(format!("{} <{RDF}type> <{iri}> .", dict.term(id)))
        })
        .collect()
}

fn minimize(
    subset: &mut Ontology,
    mut probe: impl FnMut(&Ontology) -> Option<Option<bool>>,
) -> Option<()> {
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
    Some(())
}
