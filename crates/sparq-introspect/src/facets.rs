//! Facet distributions over a filtered set of RDF subjects.

use crate::{Counted, RDF_TYPE};
use oxrdf::{NamedNode, Term};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use sparq_core::dict::{is_inline, Id, TermParts};
use sparq_core::store::Perm;
use sparq_core::Graph;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::fmt::Write;
use std::ops::ControlFlow;

/// Filters and output bounds for [`facets`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetRequest {
    /// Optional `rdf:type` class IRI restricting candidate subjects.
    pub class: Option<String>,
    /// `(predicate IRI, object N-Triples term)` filters, AND-combined.
    pub constraints: Vec<(String, String)>,
    /// Predicates whose value distributions are requested; `None` means every
    /// predicate occurring on a candidate subject.
    pub facet_predicates: Option<Vec<String>>,
    /// Maximum entries per type, predicate or object-value ranking. Numeric
    /// histograms use all matching numeric values.
    pub top_k: usize,
}

/// The retained values for one predicate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredicateValues {
    pub predicate: String,
    pub values: Vec<Counted>,
    /// Total occurrences represented by values omitted by `top_k`.
    pub elided: u64,
}

/// One equal-width interval in a numeric facet histogram.
///
/// Buckets are half-open (`[lo, hi)`) except for the final bucket, which includes
/// `hi`. A constant-valued facet has ten zero-width buckets and places every value
/// in the final, closed bucket.
#[cfg(feature = "numeric-facets")]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericBucket {
    pub lo: f64,
    pub hi: f64,
    pub count: u64,
}

/// Numeric range and fixed ten-bucket histogram for one predicate.
///
/// `count` includes finite, well-formed XSD numeric literal occurrences only.
/// Non-numeric, ill-formed, NaN, and infinite objects remain in the ordinary value
/// distribution but are excluded here so `min`, `max`, and every bucket edge stay
/// finite and ordered.
#[cfg(feature = "numeric-facets")]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericFacet {
    pub predicate: String,
    pub min: f64,
    pub max: f64,
    pub count: u64,
    pub buckets: Vec<NumericBucket>,
}

/// Facet distributions for the request's candidate subjects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(not(feature = "numeric-facets"), derive(Eq))]
pub struct FacetResponse {
    pub candidates: u64,
    pub types: Vec<Counted>,
    pub predicates: Vec<Counted>,
    pub values: Vec<PredicateValues>,
    /// Numeric summaries in predicate-IRI order. Present only with the
    /// `numeric-facets` feature; predicates without finite numeric values are omitted.
    #[cfg(feature = "numeric-facets")]
    #[serde(default)]
    pub numeric: Vec<NumericFacet>,
}

impl FacetResponse {
    /// Serialises this response as pretty JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("facet response serialises to JSON")
    }
}

fn iri_id(graph: &Graph, iri: &str) -> Option<Id> {
    let node = NamedNode::new(iri).ok()?;
    graph.id_of(&Term::NamedNode(node))
}

fn object_id(graph: &Graph, nt: &str) -> Option<Id> {
    // Parse through sparq-core so constraint syntax has exactly the same
    // RDF 1.2/N-Triples semantics as data loading, including escaped literals.
    if nt.contains(['\r', '\n']) {
        return None;
    }
    let mut line = format!("<urn:sparq:facet:s> <urn:sparq:facet:p> {nt}");
    // A complete statement with a trailing comment would hide our final dot.
    if nt.contains('#') && Graph::parse_to_triples(&line, "ntriples").is_ok() {
        return None;
    }
    line.push_str(" .");
    let (dict, rows) = Graph::parse_to_triples(&line, "ntriples").ok()?;
    graph.id_of(&dict.term(rows.first()?[2]))
}

fn matching_subjects(graph: &Graph, predicate: Id, object: Id) -> Vec<Id> {
    let pattern = [None, Some(predicate), Some(object)];
    let Some(scan) = graph.store().scan_perm(&pattern, Perm::Pos) else {
        return Vec::new();
    };
    scan.rows.iter().map(|row| scan.to_spo(row)[0]).collect()
}

fn intersect(left: Vec<Id>, right: Vec<Id>) -> Vec<Id> {
    let mut out = Vec::with_capacity(left.len().min(right.len()));
    let (mut a, mut b) = (0, 0);
    while a < left.len() && b < right.len() {
        match left[a].cmp(&right[b]) {
            std::cmp::Ordering::Less => a += 1,
            std::cmp::Ordering::Greater => b += 1,
            std::cmp::Ordering::Equal => {
                out.push(left[a]);
                a += 1;
                b += 1;
            }
        }
    }
    out
}

/// Appends a term in N-Triples syntax. With `plain`, an IRI goes without its brackets.
fn write_term(graph: &Graph, id: Id, plain: bool, out: &mut String) {
    if !is_inline(id) {
        if let TermParts::Iri { prefix, suffix } = graph.dict().term_parts(id) {
            let (open, close) = if plain { ("", "") } else { ("<", ">") };
            out.extend([open, prefix, suffix, close]);
            return;
        }
    }
    let _ = write!(out, "{}", graph.dict().term(id));
}

/// The `top_k` most frequent terms and how often the others occur. Equal counts go by the text.
fn ranked(
    graph: &Graph,
    counts: impl Iterator<Item = (Id, u64)>,
    plain: bool,
    top_k: usize,
) -> (Vec<Counted>, u64) {
    let mut elided = 0;
    let mut text = String::new();
    // The last of the retained terms is on top.
    let mut top: BinaryHeap<(Reverse<u64>, String)> = BinaryHeap::new();
    for (id, count) in counts {
        elided += count;
        let full = top.len() >= top_k;
        let last = top.peek().filter(|_| full);
        if full && last.is_none_or(|last| Reverse(count) > last.0) {
            continue;
        }
        text.clear();
        write_term(graph, id, plain, &mut text);
        if last.is_some_and(|last| (Reverse(count), &text) >= (last.0, &last.1)) {
            continue;
        }
        if full {
            top.pop();
        }
        top.push((Reverse(count), text.clone()));
    }
    let retained = top.into_sorted_vec().into_iter();
    let retained = retained.map(|(Reverse(count), iri)| {
        elided -= count;
        Counted { iri, count }
    });
    (retained.collect(), elided)
}

#[cfg(feature = "numeric-facets")]
const NUMERIC_BUCKET_COUNT: usize = 10;

#[cfg(feature = "numeric-facets")]
fn numeric_facet(predicate: String, values: Vec<(f64, u64)>) -> NumericFacet {
    debug_assert!(!values.is_empty());
    debug_assert!(values.iter().all(|(value, _)| value.is_finite()));

    let min = values.iter().map(|v| v.0).fold(f64::INFINITY, f64::min);
    let max = values.iter().map(|v| v.0).fold(f64::NEG_INFINITY, f64::max);
    let total = values.iter().map(|v| v.1).sum();
    let span = max - min;
    let mut edges = Vec::with_capacity(NUMERIC_BUCKET_COUNT + 1);
    for index in 0..=NUMERIC_BUCKET_COUNT {
        let fraction = index as f64 / NUMERIC_BUCKET_COUNT as f64;
        let edge = if span.is_finite() {
            min + span * fraction
        } else {
            // Opposite-sign finite extrema can overflow `max - min`.
            // Convex interpolation keeps every interior edge finite and ordered.
            min * (1.0 - fraction) + max * fraction
        };
        edges.push(edge);
    }
    // Avoid arithmetic drift at the two closed range endpoints.
    edges[0] = min;
    edges[NUMERIC_BUCKET_COUNT] = max;

    let mut counts = [0_u64; NUMERIC_BUCKET_COUNT];
    if min == max {
        counts[NUMERIC_BUCKET_COUNT - 1] = total;
    } else {
        for (value, occurrences) in &values {
            let bucket = if *value == max {
                NUMERIC_BUCKET_COUNT - 1
            } else {
                edges
                    .partition_point(|edge| *edge <= *value)
                    .saturating_sub(1)
            };
            counts[bucket.min(NUMERIC_BUCKET_COUNT - 1)] += occurrences;
        }
    }

    let buckets = counts
        .into_iter()
        .enumerate()
        .map(|(index, count)| NumericBucket {
            lo: edges[index],
            hi: edges[index + 1],
            count,
        })
        .collect();
    NumericFacet {
        predicate,
        min,
        max,
        count: total,
        buckets,
    }
}

/// Computes distributions over default graph subjects matching all filters.
/// With no filters, all subjects qualify. Invalid or unknown filter terms give
/// no candidates. Rankings count triples, with ties broken by ascending label.
/// Object-value distributions appear in predicate IRI order.
pub fn facets(graph: &Graph, req: &FacetRequest) -> FacetResponse {
    let rdf_type = iri_id(graph, RDF_TYPE);
    let mut filters = Vec::with_capacity(req.constraints.len() + usize::from(req.class.is_some()));
    if let Some(class) = &req.class {
        filters.push(rdf_type.zip(iri_id(graph, class)));
    }
    for (predicate, object) in &req.constraints {
        filters.push(iri_id(graph, predicate).zip(object_id(graph, object)));
    }

    // `None` stands for every subject.
    let mut filtered: Option<Vec<Id>> = None;
    for filter in filters {
        let Some((predicate, object)) = filter else {
            return empty_response();
        };
        let matching = matching_subjects(graph, predicate, object);
        filtered = Some(match filtered {
            Some(subjects) => intersect(subjects, matching),
            None => matching,
        });
    }

    let requested: Option<BTreeSet<Id>> = req
        .facet_predicates
        .as_ref()
        .map(|predicates| predicates.iter().filter_map(|p| iri_id(graph, p)).collect());
    let is_requested = |p: Id| requested.as_ref().is_none_or(|set| set.contains(&p));
    let wants_values = |p: Id| Some(p) == rdf_type || is_requested(p);
    let (candidates, counts) = match filtered {
        Some(subjects) => (
            subjects.len() as u64,
            count_filtered(graph, &subjects, wants_values),
        ),
        None => count_all(graph, wants_values),
    };

    let mut types = Vec::new();
    let mut values = BTreeMap::new();
    #[cfg(feature = "numeric-facets")]
    let mut numeric = BTreeMap::new();
    for (&predicate, found) in &counts {
        if Some(predicate) == rdf_type {
            types = ranked(graph, found.values.iter().copied(), true, req.top_k).0;
        }
        if !is_requested(predicate) {
            continue;
        }
        let mut iri = String::new();
        write_term(graph, predicate, true, &mut iri);
        #[cfg(feature = "numeric-facets")]
        {
            let numbers: Vec<_> = found
                .values
                .iter()
                .filter_map(|&(id, count)| Some((finite_number(graph, id)?, count)))
                .collect();
            if !numbers.is_empty() {
                numeric.insert(iri.clone(), numeric_facet(iri.clone(), numbers));
            }
        }
        let retained = ranked(graph, found.values.iter().copied(), false, req.top_k);
        values.insert(iri, retained);
    }
    // Preserve explicitly requested, valid predicates even when their distribution is empty.
    for predicate in req.facet_predicates.iter().flatten() {
        if NamedNode::new(predicate).is_ok() {
            values.entry(predicate.clone()).or_default();
        }
    }

    let predicates = counts.iter().map(|(&id, found)| (id, found.total));
    FacetResponse {
        candidates,
        types,
        predicates: ranked(graph, predicates, true, req.top_k).0,
        values: values
            .into_iter()
            .map(|(predicate, (values, elided))| PredicateValues {
                predicate,
                values,
                elided,
            })
            .collect(),
        #[cfg(feature = "numeric-facets")]
        numeric: numeric.into_values().collect(),
    }
}

/// The triples of one predicate, and how often each value occurs in them.
#[derive(Default)]
struct PredicateCounts {
    total: u64,
    values: Vec<(Id, u64)>,
}

/// Counts the whole graph. In POS order the triples with the same value are neighbours.
fn count_all(
    graph: &Graph,
    wants_values: impl Fn(Id) -> bool,
) -> (u64, FxHashMap<Id, PredicateCounts>) {
    let everything = [None; 3];
    let (mut subjects, mut last) = (0, None);
    let _ = graph.store().scan_batches(&everything, Some(0), |scan| {
        for row in scan.rows.iter() {
            let subject = Some(scan.to_spo(row)[0]);
            subjects += u64::from(subject != last);
            last = subject;
        }
        ControlFlow::Continue(())
    });
    let mut counts: FxHashMap<Id, PredicateCounts> = FxHashMap::default();
    let _ = graph
        .store()
        .scan_perm_batches(&everything, Perm::Pos, |scan| {
            for same in scan.rows.chunk_by(|a, b| a[..2] == b[..2]) {
                let ([predicate, object, _], count) = (same[0], same.len() as u64);
                let found = counts.entry(predicate).or_default();
                found.total += count;
                if wants_values(predicate) {
                    // The last value of a batch can go on in the next one.
                    match found.values.last_mut().filter(|v| v.0 == object) {
                        Some(last) => last.1 += count,
                        None => found.values.push((object, count)),
                    }
                }
            }
            ControlFlow::Continue(())
        });
    (subjects, counts)
}

fn count_filtered(
    graph: &Graph,
    subjects: &[Id],
    wants_values: impl Fn(Id) -> bool,
) -> FxHashMap<Id, PredicateCounts> {
    let mut counts: FxHashMap<Id, PredicateCounts> = FxHashMap::default();
    let mut values: FxHashMap<[Id; 2], u64> = FxHashMap::default();
    for &subject in subjects {
        let scan = graph.store().scan(&[Some(subject), None, None]);
        for row in scan.rows.iter() {
            let [_, predicate, object] = scan.to_spo(row);
            counts.entry(predicate).or_default().total += 1;
            if wants_values(predicate) {
                *values.entry([predicate, object]).or_insert(0) += 1;
            }
        }
    }
    for ([predicate, object], count) in values {
        let found = counts.entry(predicate).or_default();
        found.values.push((object, count));
    }
    counts
}

/// Histograms use approximate values even for uncached decimals.
#[cfg(feature = "numeric-facets")]
fn finite_number(graph: &Graph, id: Id) -> Option<f64> {
    let decimal = || match graph.dict().term(id) {
        Term::Literal(l) if l.datatype() == oxrdf::vocab::xsd::DECIMAL => {
            sparq_core::numeric_literal_f64(l.value(), l.datatype().as_str())
        }
        _ => None,
    };
    let value = graph.numeric_value(id).or_else(decimal)?;
    value.is_finite().then_some(value)
}

fn empty_response() -> FacetResponse {
    FacetResponse {
        candidates: 0,
        types: Vec::new(),
        predicates: Vec::new(),
        values: Vec::new(),
        #[cfg(feature = "numeric-facets")]
        numeric: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facets_counts_a_filtered_subject_directly() {
        let graph = Graph::load_str(
            "<http://e/a> <http://e/p> \"x\" .\n<http://e/b> <http://e/p> \"y\" .\n",
            "ntriples",
        )
        .unwrap();
        let response = facets(
            &graph,
            &FacetRequest {
                constraints: vec![("http://e/p".into(), "\"x\"".into())],
                top_k: 10,
                ..FacetRequest::default()
            },
        );
        assert_eq!(response.candidates, 1);
        assert_eq!(
            response.predicates,
            vec![Counted {
                iri: "http://e/p".into(),
                count: 1
            }]
        );
        assert!(response.to_json().contains("candidates"));
        #[cfg(not(feature = "numeric-facets"))]
        assert!(!response.to_json().contains("\"numeric\""));
    }
}
