//! Subset-minimal justifications by testing deletions of structural axioms.

use super::datatypes::DatatypeMap;
use super::dl_profile::{collect_axiom, for_each_range_in_axiom};
use super::extract::extract_with_datatype_map;
use super::model::{Axiom, AxiomRecord, DataRange, EntityKind, Literal, MapIds, Ontology};
use super::reasoner::{Budget, Consistency, DlReport, Reasoner};
use super::vocab::{iri_of, lookup_iri, Vocab, OWL, RDF, RDFS};
use oxrdf::vocab::xsd;
use rustc_hash::FxHashSet;
use sparq_core::dict::{Dict, Id, NO_ID};
use sparq_core::Graph;
use std::borrow::Cow;
use std::collections::BTreeSet;

const DATATYPE_WITNESS_CHECKS: usize = 4;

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
    let mut probe_dict = Cow::Borrowed(dict);
    if lookup_iri(dict, xsd::STRING.as_str()) == NO_ID
        && onto
            .logical_axioms()
            .any(|record| matches!(record.axiom, Axiom::DatatypeDefinition(..)))
    {
        // The probe may need an IRI absent from the source. Extending this copy
        // preserves all input IDs and leaves the caller's dictionary untouched.
        probe_dict.to_mut().intern_iri(xsd::STRING.as_str());
    }
    let mut subset = onto.clone();
    // An inconsistency of local axioms also holds after imports. Imports are irrelevant
    // to the explanation and would obscure a satisfiable answer on a tested subset.
    subset.imports.clear();
    let explanation = |remaining: &mut usize, subset: &mut Ontology, class: Option<&str>, goals| {
        explain(
            &probe_dict,
            triples,
            subset,
            map,
            remaining,
            goals,
            |dict, subset| {
                Reasoner::new_with_datatype_map(dict, subset, budget, map)
                    .ok()
                    .and_then(|r| match (class, r.consistency()) {
                        (Some(iri), Consistency::Consistent) => {
                            r.is_satisfiable(iri).map(|sat| !sat)
                        }
                        (None, Consistency::Inconsistent) => Some(true),
                        (None, Consistency::Consistent) => Some(false),
                        _ => None,
                    })
            },
        )
    };
    let mut out = Justifications::default();
    if inconsistent {
        out.inconsistency = explanation(&mut max_checks, &mut subset, None, 1);
    } else {
        // Order by IRI so the shared limit is independent of dictionary IDs.
        let mut classes: Vec<_> = unsatisfiable
            .iter()
            .filter_map(|&id| iri_of(dict, id).map(|iri| (iri, id)))
            .collect();
        classes.sort_unstable();
        for (index, (iri, id)) in classes.iter().enumerate() {
            if max_checks == 0 {
                break;
            }
            subset.axioms.clone_from(&onto.axioms);
            let goals = classes.len() - index;
            if let Some(proof) = explanation(&mut max_checks, &mut subset, Some(iri), goals) {
                out.unsatisfiable.push((*id, proof));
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
    remaining: &mut usize,
    goals: usize,
    probe: impl Fn(&Dict, &Ontology) -> Option<bool>,
) -> Option<Justification> {
    // Keep a check for replay, even if minimization uses its entire allowance.
    let mut deletion_checks = remaining.checked_sub(1)?;
    let string_datatype = lookup_iri(dict, xsd::STRING.as_str());
    let minimized = minimize(
        subset,
        &mut deletion_checks,
        goals,
        string_datatype,
        |subset| probe(dict, subset),
    );
    *remaining = deletion_checks + 1;
    minimized?;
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
    if expected != actual {
        return None;
    }
    (checked_probe(&replay, remaining, &|onto| probe(&replay_dict, onto))? == Some(true))
        .then_some(proof)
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
    remaining: &mut usize,
    goals: usize,
    string_datatype: Id,
    probe: impl Fn(&Ontology) -> Option<bool>,
) -> Option<()> {
    trim_groups(subset, remaining, goals, &probe)?;
    // Work backwards so deletions leave every earlier index intact. A countermodel for
    // a deletion remains a countermodel after further deletions by monotonicity.
    let mut unresolved = Vec::new();
    for i in (0..subset.axioms.len()).rev() {
        if !subset.axioms[i].axiom.is_logical() {
            continue;
        }
        let axiom = subset.axioms.remove(i);
        match probe_deletion(subset, &axiom.axiom, remaining, string_datatype, &probe)? {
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
            match probe_deletion(subset, &axiom.axiom, remaining, string_datatype, &probe)? {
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

fn checked_probe(
    subset: &Ontology,
    remaining: &mut usize,
    probe: &impl Fn(&Ontology) -> Option<bool>,
) -> Option<Option<bool>> {
    *remaining = remaining.checked_sub(1)?;
    Some(probe(subset))
}

fn trim_groups(
    subset: &mut Ontology,
    remaining: &mut usize,
    goals: usize,
    probe: &impl Fn(&Ontology) -> Option<bool>,
) -> Option<()> {
    let deletions_fit = |subset: &Ontology, logical, remaining: usize| {
        // Aim for an equal share among the remaining goals, with one replay per goal.
        // The current replay was set aside by the caller. If the share cannot cover
        // a group probe and a single deletion, give the current goal the full allowance.
        let share = ((remaining + 1) / goals).saturating_sub(1);
        let available = if share < 2 { remaining } else { share };
        // A deleted datatype definition can need extra probes to find a countermodel.
        logical <= available
            && subset
                .logical_axioms()
                .filter(|a| matches!(a.axiom, Axiom::DatatypeDefinition(..)))
                .count()
                <= (available - logical) / DATATYPE_WITNESS_CHECKS
    };
    let mut logical = subset.logical_axioms().count();
    if deletions_fit(subset, logical, *remaining) {
        return Some(());
    }
    let mut width = subset.axioms.len().div_ceil(2);
    // Try progressively smaller groups. Walk each round backwards to keep earlier
    // ranges valid when a group is deleted.
    while width > 1 {
        for start in (0..subset.axioms.len()).step_by(width).rev() {
            let end = (start + width).min(subset.axioms.len());
            let count = subset.axioms[start..end]
                .iter()
                .filter(|a| a.axiom.is_logical())
                .count();
            // A group that removes every logical axiom cannot preserve the verdict.
            // When there is room for a witness, keep it instead of spending a check
            // on a pair that could save just one.
            if count < 2 || count == logical || (count == 2 && logical < *remaining) {
                continue;
            }
            let original = std::mem::take(&mut subset.axioms);
            subset.axioms = original
                .iter()
                .enumerate()
                .filter(|(i, a)| !(start..end).contains(i) || !a.axiom.is_logical())
                .map(|(_, a)| a.clone())
                .collect();
            match checked_probe(subset, remaining, probe) {
                Some(Some(true)) => logical -= count,
                Some(_) => subset.axioms = original,
                None => {
                    subset.axioms = original;
                    return None;
                }
            }
            if deletions_fit(subset, logical, *remaining) {
                return Some(());
            }
        }
        width = width.div_ceil(2);
    }
    (logical <= *remaining).then_some(())
}

fn probe_deletion(
    subset: &mut Ontology,
    removed: &Axiom,
    remaining: &mut usize,
    string_datatype: Id,
    probe: &impl Fn(&Ontology) -> Option<bool>,
) -> Option<Option<bool>> {
    let verdict = checked_probe(subset, remaining, probe)?;
    let (None, Axiom::DatatypeDefinition(dt, _)) = (verdict, removed) else {
        return Some(verdict);
    };
    let mut referenced = false;
    for record in subset.logical_axioms() {
        if matches!(record.axiom, Axiom::DatatypeDefinition(id, _) if id == *dt) {
            return Some(None);
        }
        for_each_range_in_axiom(&record.axiom, &mut |range| {
            referenced |= matches!(range, DataRange::Datatype(id) if id == dt);
        });
    }
    if !referenced {
        return Some(None);
    }
    // An undefined datatype can denote any subset of the data domain (OWL 2 Direct
    // Semantics §2.2). Try both extremes, a singleton, and xsd:string so a witness
    // can supply multiple distinct values in both the datatype and its complement.
    // Only a model witnesses the deletion.
    let witnesses: [DataRange; DATATYPE_WITNESS_CHECKS] = [
        DataRange::TopLiteral,
        DataRange::ComplementOf(Box::new(DataRange::TopLiteral)),
        DataRange::OneOf(vec![Literal {
            lexical: String::new(),
            datatype: xsd::STRING.as_str().to_owned(),
            lang: None,
        }]),
        DataRange::Datatype(string_datatype),
    ];
    for range in witnesses {
        subset.axioms.push(AxiomRecord {
            axiom: Axiom::DatatypeDefinition(*dt, range),
            source: Vec::new(),
        });
        let witness = checked_probe(subset, remaining, probe);
        // The synthetic definition is only part of the deletion probe.
        subset.axioms.pop();
        if witness? == Some(false) {
            return Some(Some(false));
        }
    }
    Some(None)
}
