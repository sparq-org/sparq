//! [`facets`] against counting every triple by hand, on stores in every state.

use oxrdf::Term;
use sparq_core::Graph;
use sparq_introspect::{facets, Counted, FacetRequest};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) % n
    }
}

fn plain(term: &Term) -> String {
    match term {
        Term::NamedNode(node) => node.as_str().to_owned(),
        other => other.to_string(),
    }
}

fn ranked(counts: &BTreeMap<String, u64>, top_k: usize) -> Vec<Counted> {
    let counted = |(iri, &count): (&String, &u64)| Counted {
        iri: iri.clone(),
        count,
    };
    let mut all: Vec<_> = counts.iter().map(counted).collect();
    // The sort is stable, so equal counts stay in the order of the text.
    all.sort_by_key(|v| std::cmp::Reverse(v.count));
    all.truncate(top_k);
    all
}

fn check(graph: &Graph, req: &FacetRequest) -> usize {
    let triples: BTreeSet<[String; 3]> = graph
        .iter_ids()
        .map(|[s, p, o]| {
            let term = |id| graph.dict().term(id);
            [term(s).to_string(), plain(&term(p)), term(o).to_string()]
        })
        .collect();
    let class = req
        .class
        .iter()
        .map(|c| (RDF_TYPE.to_owned(), format!("<{c}>")));
    let filters: Vec<_> = class.chain(req.constraints.iter().cloned()).collect();
    let mut subjects: BTreeSet<&String> = triples.iter().map(|[s, ..]| s).collect();
    subjects.retain(|s| {
        let has =
            |(p, o): &(String, String)| triples.contains(&[(*s).clone(), p.clone(), o.clone()]);
        filters.iter().all(has)
    });
    let (mut types, mut predicates) = (BTreeMap::new(), BTreeMap::new());
    let mut values: BTreeMap<&String, BTreeMap<String, u64>> = BTreeMap::new();
    let requested = req.facet_predicates.as_ref();
    values.extend(
        requested
            .into_iter()
            .flatten()
            .map(|p| (p, BTreeMap::new())),
    );
    for [_, p, o] in triples.iter().filter(|[s, ..]| subjects.contains(s)) {
        *predicates.entry(p.clone()).or_insert(0) += 1;
        if p == RDF_TYPE {
            let class = o.trim_start_matches('<').trim_end_matches('>');
            *types.entry(class.to_owned()).or_insert(0) += 1;
        }
        if requested.is_none_or(|list| list.contains(p)) {
            *values.entry(p).or_default().entry(o.clone()).or_insert(0) += 1;
        }
    }

    let found = facets(graph, req);
    assert_eq!(found.candidates, subjects.len() as u64, "{req:?}");
    assert_eq!(found.types, ranked(&types, req.top_k), "{req:?}");
    assert_eq!(found.predicates, ranked(&predicates, req.top_k), "{req:?}");
    assert_eq!(found.values.len(), values.len(), "{req:?}");
    for (facet, (predicate, counts)) in found.values.iter().zip(&values) {
        assert_eq!(&facet.predicate, *predicate, "{req:?}");
        assert_eq!(facet.values, ranked(counts, req.top_k), "{req:?}");
        let retained: u64 = facet.values.iter().map(|v| v.count).sum();
        assert_eq!(
            facet.elided,
            counts.values().sum::<u64>() - retained,
            "{req:?}"
        );
    }
    subjects.len()
}

/// Terms whose text sorts differently from their ids, their values and their plain text.
fn object(rng: &mut Lcg) -> String {
    match rng.below(7) {
        0 => format!("\"{}\"^^<{INTEGER}>", rng.below(12)),
        1 => format!("\"v {}\"@en", rng.below(4)),
        2 => format!("\"quote \\\" {}\\n\"", rng.below(3)),
        3 => format!("_:b{}", rng.below(3)),
        4 => format!("<urn:o{}>", rng.below(12)),
        _ => format!("<http://e/n{}>", rng.below(12)),
    }
}

fn triple(rng: &mut Lcg) -> String {
    let (s, p) = (rng.below(40), rng.below(6));
    match p {
        0 => format!(
            "<http://e/s{s}> <{RDF_TYPE}> <http://e/C{}> .",
            rng.below(3)
        ),
        1 => format!("<http://e/s{s}> <http://e/color> \"{}\" .", rng.below(3)),
        // More rows with one value than a batch of a scan holds.
        2 => format!("<http://e/x{}> <http://e/same> \"same\" .", rng.below(9000)),
        _ => format!("<http://e/s{s}> <http://e/p{p}> {} .", object(rng)),
    }
}

fn terms(nt: &str) -> Vec<[Term; 3]> {
    let graph = Graph::load_str(nt, "ntriples").unwrap();
    let term = |id| graph.dict().term(id);
    graph.iter_ids().map(|row| row.map(term)).collect()
}

#[test]
fn counts_match_every_triple() {
    let mut rng = Lcg(7);
    let mut matched = 0;
    for round in 0..12 {
        let size = if round % 4 == 0 { 12_000 } else { 400 };
        let mut nt = String::new();
        for _ in 0..size {
            let _ = writeln!(nt, "{}", triple(&mut rng));
        }
        let mut graph = Graph::load_str(&nt, "ntriples").unwrap();
        if round % 2 == 0 {
            graph = graph.into_compressed();
        }
        if round % 3 != 0 {
            let added: String = (0..60).map(|_| triple(&mut rng) + "\n").collect();
            let removed: String = nt.lines().step_by(7).map(|l| format!("{l}\n")).collect();
            graph.apply_delta(&terms(&added), &terms(&removed)).unwrap();
        }
        for _ in 0..12 {
            let color = ("http://e/color".into(), format!("\"{}\"", rng.below(3)));
            let some = ["http://e/color", RDF_TYPE, "http://e/p3", "http://e/none"];
            let req = FacetRequest {
                class: (rng.below(3) == 0).then(|| format!("http://e/C{}", rng.below(3))),
                constraints: (rng.below(3) == 0).then_some(color).into_iter().collect(),
                facet_predicates: (rng.below(2) == 0).then(|| {
                    some[rng.below(3) as usize..]
                        .iter()
                        .map(|p| p.to_string())
                        .collect()
                }),
                top_k: [0, 1, 3, 5, usize::MAX][rng.below(5) as usize],
            };
            matched += usize::from(check(&graph, &req) > 0);
        }
    }
    assert!(matched > 100, "{matched}");
}
